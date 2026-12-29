    /// A git action with its repositories looked up here, not on a thread.
    fn run_git(state: &mut AppState, action: Action, w: &Workers) {
        let Action::GitRun { op, paths, confirmed } = action else { panic!("not a git run") };
        let repos = crate::git::places(&op, &paths);
        let window = state.window;
        state.apply(Action::GitRunIn { op, paths, repos, confirmed, from: None, window }, w);
    }

    /// What `AddTreeRoot` comes to, with the folder's real name found here.
    fn shown_root(path: impl Into<PathBuf>) -> Action {
        // One made up is what it says, whatever this machine has by the name.
        let path = path.into();
        let real = path.starts_with(crate::testing::temp_root()).then(|| crate::disk::real(&path).ok()).flatten();
        Action::ShowTreeRoot { path: real.unwrap_or(path), window: None, reveal: None }
    }

    /// What goes to the prose checker is every character of the window, in
    /// order: the prose the server reads, and the code between it as markup,
    /// which is what keeps the offsets that come back meaning what they say.
    #[test]
    fn the_pieces_cover_the_window_without_a_gap() {
        use crate::syntax::{HighlightMap, Prose};
        let source = "let a = 1; // one\nlet b = 2; // two\n";
        let text = ropey::Rope::from_str(source);
        let map = HighlightMap {
            first: 0,
            lines: vec![Box::from(Vec::new()); 2],
            prose: vec![
                Prose { line: 0, start: 11, end: 17 },
                Prose { line: 1, start: 11, end: 17 },
            ],
            ..Default::default()
        };
        let pieces = prose_pieces(&text, &map, 10_000);
        let joined: String = pieces.iter().map(|p| p.text.as_str()).collect();
        assert_eq!(joined, "let a = 1; // one\nlet b = 2; // two");
        let prose: Vec<&str> = pieces
            .iter()
            .filter(|p| p.prose)
            .map(|p| p.text.as_str())
            .collect();
        assert_eq!(prose, vec!["// one", "// two"]);
    }

    /// The ceiling cuts between runs, never inside one: half a sentence
    /// checked is a complaint about a sentence nobody wrote.
    #[test]
    fn the_ceiling_cuts_on_a_boundary() {
        use crate::syntax::{HighlightMap, Prose};
        let text = ropey::Rope::from_str("// aaaaa\n// bbbbb\n");
        let map = HighlightMap {
            first: 0,
            lines: vec![Box::from(Vec::new()); 2],
            prose: vec![
                Prose { line: 0, start: 0, end: 8 },
                Prose { line: 1, start: 0, end: 8 },
            ],
            ..Default::default()
        };
        let pieces = prose_pieces(&text, &map, 10);
        let prose: Vec<&str> = pieces
            .iter()
            .filter(|p| p.prose)
            .map(|p| p.text.as_str())
            .collect();
        assert_eq!(prose, vec!["// aaaaa"]);
    }

    use super::*;

    /// What a pin is filed under. An extension when there is one, and the whole
    /// name when the "extension" is really the name — `.bashrc` has no suffix,
    /// it has a leading dot — because those are the files the definitions match
    /// by name too.
    #[test]
    fn a_pin_is_keyed_by_extension_or_by_the_whole_name() {
        let key = |p: &str| pin_key(Some(Path::new(p)));
        assert_eq!(key("/a/b/settings.json").as_deref(), Some("json"));
        assert_eq!(key("/a/b/README.MD").as_deref(), Some("md"));
        assert_eq!(key("/a/b/Makefile").as_deref(), Some("makefile"));
        assert_eq!(key("/a/b/.bashrc").as_deref(), Some(".bashrc"));
        assert_eq!(pin_key(None), None);
    }

    /// A squiggle and a signature are one answer: what the server complained
    /// about goes above what it said the thing *is*, in one popup, rather than
    /// in a tooltip beside it.
    #[test]
    fn a_complaint_goes_above_the_answer_in_the_same_popup() {
        use crate::state::document::{Diagnostic, Severity};
        let mut doc = Document::new(None, Rope::from_str("let unused = 1\n"));
        doc.diagnostics.accept(
            0,
            vec![Diagnostic {
                said: Default::default(),
                line: 0,
                start_u16: 4,
                end_line: 0,
                end_u16: 10,
                severity: Severity::Warning,
                message: "value is never read".into(),
                source: Some("rustc".into()),
                unused: false,
                deprecated: false,
                related: Vec::new(),
                page: None,
            }]
            .into(),
        );
        // Under the word it marks.
        let (markdown, severities) = diagnostics_markdown(&doc.diagnostics_at(5));
        assert_eq!(severities, vec![Severity::Warning]);
        assert!(markdown.contains("warning"), "{markdown:?}");
        assert!(markdown.contains("rustc"), "{markdown:?}");
        // One blank line under it and nothing else: the coloured block the
        // popup draws is what separates a complaint from the answer.
        assert!(markdown.ends_with("read\n\n"), "{markdown:?}");
        // What the popup shows: the complaint first, then the answer, with the
        // markup gone and the emphasis recorded where it was.
        let rendered = crate::syntax::markdown::render(
            &format!("{markdown}```rust\nlet unused: i32\n```"),
            Language::Rust,
            None,
        );
        let first = rendered.text.lines().next().unwrap();
        assert!(first.starts_with("warning (rustc):"), "{first:?}");
        assert!(rendered.text.contains("let unused: i32"));
        assert!(!rendered.emphasis.is_empty());
        // Anywhere else on the line it says nothing at all.
        assert_eq!(diagnostics_markdown(&doc.diagnostics_at(0)).0, "");
    }
    use ropey::Rope;
    use super::tab::Transform;

    /// Typing that writes no tag of its own — what these tests are about is
    /// the operation, not what a `>` does on the way. Close Tag is a command
    /// rather than a keystroke, so it answers whatever `scan` allows.
    const NO_TAGS: TagEdits = TagEdits {
        close: false,
        scan: 20_000,
    };

    /// What these tests hand an operation: a four-column tab stop, the default
    /// word separators, no tag closing, and whichever automatic edits and
    /// language rules the test is about. Through `edit_rules`, so a switch
    /// resolves here exactly as it does in `AppState::edit`.
    fn test_prefs(
        doc: &Document,
        auto: crate::user::settings::AutoEdits,
        rules: Option<crate::syntax::SyntaxRules>,
    ) -> EditPrefs<'static> {
        EditPrefs {
            tab_width: 4,
            // Resolved the way `AppState::edit` resolves it, minus the settings
            // these tests have none of: what the file itself says, spaces where
            // it says nothing.
            indent_tabs: doc.indent.tabs.unwrap_or(false),
            separators: crate::user::settings::DEFAULT_WORD_SEPARATORS,
            tags: NO_TAGS,
            auto,
            rules: edit_rules(rules.map(std::sync::Arc::new), auto),
        }
    }

    /// Run one whole-line operation over `text` with the caret (or selection)
    /// at the given character range, and return the resulting text.
    fn apply(text: &str, sel: std::ops::Range<usize>, op: EditOp) -> Option<String> {
        let mut doc = Document::new(None, Rope::from_str(text));
        let caret = Caret {
            anchor: sel.start,
            cursor: sel.end,
            goal_col: None,
            primary: true,
        };
        let prefs = test_prefs(&doc, crate::user::settings::AutoEdits::ALL, None);
        let (edits, _) = build_edits(&doc, &fold::Folds::default(), &caret, &op, &prefs)?;
        for edit in &edits {
            doc.apply_edit(edit);
        }
        Some(doc.text.to_string())
    }

    /// One operation, several carets, one transaction. Each caret's own edit
    /// has to land where that caret is *after* the earlier ones grew or shrank
    /// the text ahead of it — get the running offset wrong and the second
    /// caret types into the wrong column.
    fn at_carets(text: &str, carets: &[(usize, usize)], op: EditOp) -> (String, Vec<(usize, usize)>) {
        at_carets_of(text, carets, op, None)
    }

    /// The same, for a document whose language has told the editor what it calls
    /// a comment and how it indents — what the colourer reports with the
    /// colours, and what every one of these operations reads instead of the
    /// twenty-one-row table.
    fn at_carets_of(
        text: &str,
        carets: &[(usize, usize)],
        op: EditOp,
        rules: Option<crate::syntax::SyntaxRules>,
    ) -> (String, Vec<(usize, usize)>) {
        at_carets_auto(text, carets, op, rules, crate::user::settings::AutoEdits::ALL)
    }

    /// And the same with the switches over what a keystroke may do by itself,
    /// which is what the settings and the per-language list resolve to.
    fn at_carets_auto(
        text: &str,
        carets: &[(usize, usize)],
        op: EditOp,
        rules: Option<crate::syntax::SyntaxRules>,
        auto: crate::user::settings::AutoEdits,
    ) -> (String, Vec<(usize, usize)>) {
        let mut doc = Document::new(None, Rope::from_str(text));
        doc.syntax_rules = rules.clone().map(std::sync::Arc::new);
        let carets: Vec<Caret> = carets
            .iter()
            .map(|&(anchor, cursor)| Caret {
                anchor,
                cursor,
                goal_col: None,
                primary: false,
            })
            .collect();
        let prefs = test_prefs(&doc, auto, rules);
        let (edits, after) =
            apply_at_carets(&mut doc, &fold::Folds::default(), &carets, &op, &prefs).unwrap();
        let out = doc.text.to_string();
        // And it undoes as the one action it was.
        doc.history.record_as(
            Transaction::new(Carets::Of(TabId(0), carets, after.clone()), edits),
            history::Grouping::Alone,
        );
        assert!(doc.undo().is_some());
        assert_eq!(doc.text.to_string(), text, "undo did not restore the text");
        (out, after.iter().map(|c| c.range()).collect())
    }

    /// The C rules, as Sublime's own `.tmPreferences` write them — the token
    /// carries its trailing space and the patterns are Oniguruma.
    fn c_rules() -> crate::syntax::SyntaxRules {
        crate::syntax::SyntaxRules {
            comments: crate::syntax::Comments { line: vec!["// ".into()], block: Some(("/*".into(), "*/".into())), ..Default::default() },
            text_scope: false,
            increase_indent: Some(r##"^.*\{[^}"']*$"##.into()),
            decrease_indent: Some(r"^(.*\*/)?\s*\}".into()),
            // Cut down from C's own, which is fifty lines of `(?x)` with a
            // subexpression call in it: a braceless `if (…)` or `else`, and
            // nothing on the line after it.
            bracket_indent: Some(r"^\s*(?:else|(?:else\s+)?if|while|for)\b[^;]*$".into()),
            disable_indent_next_line: None,
            // C's own says preprocessor directives, `template<…>` headers and
            // standalone comment delimiters; the `#` is the half these tests
            // reach.
            unindented_line: Some(r"^\s*#".into()),
            // C's package sets `indentSquareBrackets`, and `indentParens` is
            // the answer Sublime's `Default` package gives every `source.*`.
            indent_parens: true,
            indent_square_brackets: true,
            preserve_indent: false,
            indent_on_paste: None,
        }
    }

    /// The whole point of reading `.tmPreferences`: the token comes from the
    /// language rather than from a table with twenty-one rows in it, and it
    /// arrives with its own trailing space, which must not be doubled.
    #[test]
    fn a_comment_is_what_the_language_says_it_is() {
        let rules = crate::syntax::SyntaxRules {
            comments: crate::syntax::Comments { line: vec!["-- ".into()], ..Default::default() },
            ..Default::default()
        };
        let (text, _) = at_carets_of(
            "keep\n",
            &[(0, 0)],
            EditOp::ToggleComment,
            Some(rules.clone()),
        );
        assert_eq!(text, "-- keep\n");
        // And back off again, taking the space it put there and nothing else.
        let (text, _) = at_carets_of("-- keep\n", &[(0, 0)], EditOp::ToggleComment, Some(rules));
        assert_eq!(text, "keep\n");
    }

    /// The rules of a language of braces and `/* */` comments.
    fn braces() -> crate::syntax::SyntaxRules {
        crate::syntax::SyntaxRules {
            comments: crate::syntax::Comments { line: vec!["// ".into()], block: Some(("/* ".into(), " */".into())), ..Default::default() },
            increase_indent: Some(r"\{\s*$".into()),
            decrease_indent: Some(r"^\s*[\]})]".into()),
            ..Default::default()
        }
    }

    /// Whatever stands between, a closer goes under the line that opened it.
    #[test]
    fn a_closer_is_level_with_the_line_of_its_opener() {
        let closed = |text: &str, c: &str| {
            let mut doc = Document::new(None, Rope::from_str(text));
            doc.syntax_rules = Some(std::sync::Arc::new(braces()));
            let source = syntect::parsing::Scope::new("source").unwrap();
            let lines = text.lines().map(|line| Box::from([crate::syntax::Span { start: 0, end: line.chars().count() as u32, scope: 0 }])).collect();
            assert!(doc.highlights.accept(0, crate::syntax::HighlightMap { lines, stacks: vec![Box::from([source])], ..Default::default() }));
            let at = doc.len_chars();
            let caret = Caret { anchor: at, cursor: at, goal_col: None, primary: false };
            let prefs = test_prefs(&doc, crate::user::settings::AutoEdits::ALL, Some(braces()));
            apply_at_carets(&mut doc, &fold::Folds::default(), &[caret], &EditOp::Insert(c.into()), &prefs).unwrap();
            doc.text.to_string().lines().last().unwrap().to_string()
        };
        assert_eq!(closed("f() {\n    a(b,\n        c);\n    ", "}"), "}");
        assert_eq!(closed("    f(function () {\n        a = [\n            1,\n            ", "]"), "        ]");
        assert_eq!(closed("a = [\n    b(1,\n      2),\n    ", "]"), "]");
        // One that answers nothing goes a step out of the line above.
        assert_eq!(closed("        a;\n        ", "}"), "    }");
    }

    #[test]
    fn a_line_break_between_two_brackets_opens_a_block() {
        let broken = |text: &str| {
            let at = text.find('|').unwrap();
            at_carets_of(&text.replace('|', ""), &[(at, at)], EditOp::Newline, Some(braces()))
        };
        assert_eq!(broken("a = [|];\n"), ("a = [\n    \n];\n".into(), vec![(10, 10)]));
        assert_eq!(broken("  f(|)\n").0, "  f(\n      \n  )\n");
        assert_eq!(broken("f(a|)\n").0, "f(a\n)\n");
        // Under a comment, where its first line started.
        assert_eq!(broken("  /**\n   * a\n   */|\n").0, "  /**\n   * a\n   */\n  \n");
        assert_eq!(broken("  /**\n   * a|\n   */\n").0, "  /**\n   * a\n   \n   */\n");
    }

    #[test]
    fn a_comment_is_begun_on_an_empty_line() {
        let toggled = |text: &str, at, op| at_carets_of(text, &[(at, at)], op, Some(braces()));
        assert_eq!(toggled("a\n    \n", 4, EditOp::ToggleComment), ("a\n    // \n".into(), vec![(9, 9)]));
        assert_eq!(toggled("a\n    // \n", 9, EditOp::ToggleComment), ("a\n    \n".into(), vec![(6, 6)]));
        assert_eq!(toggled("\n", 0, EditOp::ToggleBlockComment), ("/*  */\n".into(), vec![(3, 3)]));
        assert_eq!(toggled("/*  */\n", 3, EditOp::ToggleBlockComment).0, "\n");
    }

    /// Whatever the language calls a comment comes off, in any case, and a word
    /// that only starts like one is no comment.
    #[test]
    fn every_marker_of_a_language_comes_off() {
        let rules = crate::syntax::SyntaxRules {
            comments: crate::syntax::Comments { line: vec!["rem ".into(), ":: ".into(), "@rem ".into()], ..Default::default() },
            ..Default::default()
        };
        for (text, expected) in [
            ("REM echo\n", "echo\n"),
            (":: echo\n", "echo\n"),
            ("  @Rem echo\n", "  echo\n"),
            ("rem a\n:: b\n", "a\nb\n"),
            ("rem\n", "\n"),
            ("remove x\n", "rem remove x\n"),
            ("rem a\nb\n", "rem rem a\nrem b\n"),
        ] {
            let end = text.chars().count() - 1;
            let (out, _) = at_carets_of(text, &[(0, end)], EditOp::ToggleComment, Some(rules.clone()));
            assert_eq!(out, expected, "{text:?}");
        }
    }

    /// A caret in a script comments as the script does, one in the page around it
    /// as the page: each its own way in the same keystroke.
    #[test]
    fn each_caret_comments_in_the_language_of_its_line() {
        let page = crate::syntax::Comments { block: Some(("<!-- ".into(), " -->".into())), ..Default::default() };
        let script = crate::syntax::Comments { line: vec!["// ".into()], ..Default::default() };
        let rules = crate::syntax::SyntaxRules { comments: page, ..Default::default() };
        let mut doc = Document::new(None, Rope::from_str("<p>\nlet a;\n"));
        doc.syntax_rules = Some(std::sync::Arc::new(rules.clone()));
        let map = crate::syntax::HighlightMap { comments: vec![(1, std::sync::Arc::new(script))], ..Default::default() };
        assert!(doc.highlights.accept(0, map));
        let caret = |cursor| Caret { anchor: cursor, cursor, goal_col: None, primary: false };
        let carets = [caret(0), caret(4)];
        let prefs = test_prefs(&doc, crate::user::settings::AutoEdits::ALL, Some(rules));
        let (edits, _) = apply_at_carets(&mut doc, &fold::Folds::default(), &carets, &EditOp::ToggleComment, &prefs).unwrap();
        assert_eq!(edits.len(), 2);
        assert_eq!(doc.text.to_string(), "<!-- <p> -->\n// let a;\n");
    }

    /// A language with no line comment at all says so by shipping only a block
    /// one, and then Ctrl+/ wraps rather than prefixes. CSS is the case.
    #[test]
    fn a_language_with_only_a_block_comment_wraps_the_line() {
        let rules = crate::syntax::SyntaxRules {
            comments: crate::syntax::Comments { block: Some(("/*".into(), "*/".into())), ..Default::default() },
            ..Default::default()
        };
        let (text, _) = at_carets_of(
            "  a { b: c }\n",
            &[(0, 0)],
            EditOp::ToggleComment,
            Some(rules.clone()),
        );
        assert_eq!(text, "  /* a { b: c } */\n");
        let (text, _) = at_carets_of(
            "  /* a { b: c } */\n",
            &[(0, 0)],
            EditOp::ToggleComment,
            Some(rules.clone()),
        );
        assert_eq!(text, "  a { b: c }\n");

        // And it stays one comment *per line* across a selection, because here
        // the wrap is standing in for a line comment: Ctrl+/ is about the lines
        // the caret touches. One comment around the lot is what the block
        // command is for, and it is a different key.
        let (text, _) = at_carets_of(
            "a {\nb: c\n}\n",
            &[(0, 10)],
            EditOp::ToggleComment,
            Some(rules.clone()),
        );
        assert_eq!(text, "/* a { */\n/* b: c */\n/* } */\n");
        let (text, _) = at_carets_of(
            "a {\nb: c\n}\n",
            &[(0, 10)],
            EditOp::ToggleBlockComment,
            Some(rules),
        );
        assert_eq!(text, "/* a {\nb: c\n} */\n", "the block command wrapped each line");
    }

    /// The block command over several lines is one comment: open at the first
    /// line's text, close after the last line's, every line keeping its own
    /// indentation — and it comes back off as one.
    #[test]
    fn a_block_comment_over_several_lines_is_one_comment() {
        let (text, carets) = at_carets_of(
            "void f() {\n    g();\n}\n",
            &[(0, 21)],
            EditOp::ToggleBlockComment,
            Some(c_rules()),
        );
        assert_eq!(text, "/* void f() {\n    g();\n} */\n");
        let (text, _) = at_carets_of(
            "/* void f() {\n    g();\n} */\n",
            &[(0, 0)],
            EditOp::ToggleBlockComment,
            Some(c_rules()),
        );
        assert_eq!(text, "void f() {\n    g();\n}\n");
        assert!(!carets.is_empty());
    }

    /// A caret standing inside a comment that spans lines, with nothing
    /// selected, is asking about *that* comment: the lines it touches are the
    /// middle of one and say nothing on their own.
    ///
    /// Without this the toggle wraps a second pair around one line of it, which
    /// is how `/* /*` gets into a file.
    #[test]
    fn a_caret_inside_a_comment_uncomments_the_whole_of_it() {
        let commented = "/* void f() {\n    g();\n} */\n";
        for at in [0, 16, 24] {
            let (text, _) = at_carets_of(
                commented,
                &[(at, at)],
                EditOp::ToggleBlockComment,
                Some(c_rules()),
            );
            assert_eq!(
                text, "void f() {\n    g();\n}\n",
                "a caret at {at} did not find the comment it is in"
            );
        }
    }

    /// Two carets inside one comment are two carets in one block, and it is
    /// uncommented once.
    ///
    /// The reach out to the comment happens where the carets are fused into
    /// blocks, not in the toggle: done per caret afterwards, each would rewrite
    /// the same lines and the second would be editing what the first had
    /// already changed.
    #[test]
    fn two_carets_in_one_comment_uncomment_it_once() {
        let (text, _) = at_carets_of(
            "/* a\nb */\n",
            &[(3, 3), (6, 6)],
            EditOp::ToggleBlockComment,
            Some(c_rules()),
        );
        assert_eq!(text, "a\nb\n");
    }

    /// And the row over it says so: the caption asks with the operation its own
    /// row will run, so the block row sees the comment the caret is inside
    /// while the line row — which only ever acts on the lines in hand — does
    /// not.
    #[test]
    fn the_block_row_sees_the_comment_the_caret_is_inside() {
        let mut state = AppState::default();
        let doc = state
            .docs
            .insert(Document::new(None, Rope::from_str("/* a\nb */\n")));
        state.docs[doc].syntax_rules = Some(std::sync::Arc::new(c_rules()));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        let view = state.views.get_mut(&tab).unwrap();
        // On the middle of it, where the line says nothing on its own.
        view.set_carets(vec![Caret { anchor: 6, cursor: 6, goal_col: None, primary: true }]);
        assert_eq!(
            state.comment_caption(tab, true).as_deref(),
            Some("Uncomment Block")
        );
        assert_eq!(
            state.comment_caption(tab, false).as_deref(),
            Some("Comment Lines"),
            "the line row is about the line it is on"
        );
    }

    /// And a caret that is *between* two comments is not inside either: there
    /// is a marker above that closes and one below that opens, and the line in
    /// hand is plain code, so it is commented like any other line.
    #[test]
    fn a_caret_between_two_comments_is_inside_neither() {
        let (text, _) = at_carets_of(
            "/* a */\nx;\n/* b */\n",
            &[(8, 8)],
            EditOp::ToggleBlockComment,
            Some(c_rules()),
        );
        assert_eq!(text, "/* a */\n/* x; */\n/* b */\n");
    }

    /// A selection dragged past the end of a block ends on a blank line, and
    /// the closing marker belongs on the last line with something on it — a
    /// `*/` alone down there is not what was asked for.
    #[test]
    fn the_markers_go_on_the_lines_that_have_something_on_them() {
        let (text, _) = at_carets_of(
            "a;\nb;\n\n",
            &[(0, 6)],
            EditOp::ToggleBlockComment,
            Some(c_rules()),
        );
        assert_eq!(text, "/* a;\nb; */\n\n");
    }

    /// Two languages put the marker in column one and mean it: fixed-form
    /// Fortran, where a `C` is a comment there and nothing anywhere else, and
    /// Makefile, which wants its `#` outside the tab a recipe line starts with.
    #[test]
    fn a_comment_marker_can_belong_at_the_margin() {
        let rules = crate::syntax::SyntaxRules {
            comments: crate::syntax::Comments { line: vec!["# ".into()], line_at_margin: true, ..Default::default() },
            ..Default::default()
        };
        let (text, _) = at_carets_of(
            "\tcc -o a a.c\n",
            &[(1, 1)],
            EditOp::ToggleComment,
            Some(rules.clone()),
        );
        assert_eq!(text, "# \tcc -o a a.c\n", "at the margin, not inside the tab");
        // And found there again on the way back off.
        let (text, _) = at_carets_of(
            "# \tcc -o a a.c\n",
            &[(0, 0)],
            EditOp::ToggleComment,
            Some(rules),
        );
        assert_eq!(text, "\tcc -o a a.c\n");
    }

    /// A caret on a blank line inside a commented selection is moved by the
    /// lines above it, which are the only lines being edited. Set against the
    /// caret's own line alone — which is what this did — it stayed where it was
    /// while the text under it grew, and ended up in the wrong column.
    #[test]
    fn a_caret_on_a_blank_line_moves_with_the_lines_above_it() {
        let rules = crate::syntax::SyntaxRules {
            comments: crate::syntax::Comments { line: vec!["# ".into()], ..Default::default() },
            ..Default::default()
        };
        // Three lines, the middle one blank, selected end to end. Two `# ` go
        // in, and the caret at the end has both of them in front of it.
        let (text, carets) = at_carets_of(
            "a\n\nb\n",
            &[(0, 5)],
            EditOp::ToggleComment,
            Some(rules.clone()),
        );
        assert_eq!(text, "# a\n\n# b\n");
        assert_eq!(carets, [(0, 9)], "past both markers, not past neither");

        // And the caret at column 0 of an indented line is not moved at all:
        // the marker goes in after it.
        let (text, carets) = at_carets_of("    a\n", &[(0, 0)], EditOp::ToggleComment, Some(rules));
        assert_eq!(text, "    # a\n");
        assert_eq!(carets, [(0, 0)], "still in front of the indent");
    }

    /// A language that has answered is not second-guessed by the table, and CSS
    /// is why. `Language::Css` used to answer `//` there, which is not a comment
    /// in CSS at all — a stylesheet commented that way silently stops applying —
    /// and the block comment the language itself ships was never reached
    /// because the fallback got asked first.
    #[test]
    fn the_table_does_not_talk_over_a_language_that_has_answered() {
        let mut doc = Document::new(
            Some(std::path::PathBuf::from("site.css")),
            Rope::from_str("a { }\n"),
        );
        assert_eq!(doc.language, crate::syntax::Language::Css);
        doc.syntax_rules = Some(std::sync::Arc::new(crate::syntax::SyntaxRules {
            comments: crate::syntax::Comments { block: Some(("/*".into(), "*/".into())), ..Default::default() },
            ..Default::default()
        }));
        let caret = Caret { anchor: 0, cursor: 0, goal_col: None, primary: true };
        let prefs = test_prefs(&doc, crate::user::settings::AutoEdits::ALL, doc.syntax_rules.as_deref().cloned());
        apply_at_carets(
            &mut doc,
            &fold::Folds::default(),
            &[caret],
            &EditOp::ToggleComment,
            &prefs,
        )
        .unwrap();
        assert_eq!(doc.text.to_string(), "/* a { } */\n");
    }

    /// A line that opens and closes with the markers and is *two* comments with
    /// code between them is not a wrapped line, and the toggle may not take the
    /// outer pair off it: that deletes markers the user wrote out of the middle
    /// of their own line. Wrapping it again is wrong and obvious and undoes.
    #[test]
    fn uncommenting_never_deletes_a_marker_out_of_the_middle_of_a_line() {
        let rules = crate::syntax::SyntaxRules {
            comments: crate::syntax::Comments { block: Some(("/*".into(), "*/".into())), ..Default::default() },
            ..Default::default()
        };
        let (text, _) = at_carets_of(
            "/* a */ b /* c */\n",
            &[(0, 0)],
            EditOp::ToggleComment,
            Some(rules),
        );
        assert_eq!(text, "/* /* a */ b /* c */ */\n");
    }

    /// Every caret, like everything else here: three lines commented in one
    /// step, each by its own caret.
    #[test]
    fn commenting_happens_at_every_caret() {
        let rules = crate::syntax::SyntaxRules {
            comments: crate::syntax::Comments { line: vec!["# ".into()], ..Default::default() },
            ..Default::default()
        };
        let (text, _) = at_carets_of(
            "a\nb\nc\n",
            &[(0, 0), (2, 2), (4, 4)],
            EditOp::ToggleComment,
            Some(rules),
        );
        assert_eq!(text, "# a\n# b\n# c\n");
    }

    /// A line that opens a block indents the one after it, by the language's own
    /// rule and not by anything this editor knows about braces.
    #[test]
    fn return_follows_the_languages_indentation_rule() {
        let (text, carets) = at_carets_of(
            "    if (x) {\n",
            &[(12, 12)],
            EditOp::Newline,
            Some(c_rules()),
        );
        assert_eq!(text, "    if (x) {\n        \n");
        // On the new line, past the indent it was given.
        assert_eq!(carets, [(21, 21)]);
    }

    /// Return between `{` and `}` puts the brace on a line of its own, back at
    /// the indent of the line that opened it, and leaves the caret between them.
    #[test]
    fn return_between_a_brace_pair_opens_a_body() {
        let (text, carets) = at_carets_of("if (x) {}\n", &[(8, 8)], EditOp::Newline, Some(c_rules()));
        assert_eq!(text, "if (x) {\n    \n}\n");
        assert_eq!(carets, [(13, 13)]);
    }

    /// The `}` typed at the front of a line lands level with the line that
    /// opened the block, not where the line above it sat. `decreaseIndentPattern`
    /// is in 53 of Sublime's preference files and this is what it is for.
    #[test]
    fn a_closing_brace_finds_its_own_column_as_it_is_typed() {
        // The line above is inside the block, so the brace is a step out of it.
        let (text, carets) = at_carets_of(
            "if (x) {\n    foo();\n    ",
            &[(24, 24)],
            EditOp::Insert("}".into()),
            Some(c_rules()),
        );
        assert_eq!(text, "if (x) {\n    foo();\n}");
        assert_eq!(carets, [(21, 21)], "just past the brace, in its new column");

        // And when the line above is the one that opened it, the brace is level
        // with that line rather than a step out of it.
        let (text, _) = at_carets_of(
            "    if (x) {\n        ",
            &[(21, 21)],
            EditOp::Insert("}".into()),
            Some(c_rules()),
        );
        assert_eq!(text, "    if (x) {\n    }");
    }

    /// Every other keystroke pays nothing and moves nothing — including the ones
    /// that come after the line has already found its column, which is what lets
    /// this run on each character rather than on the one that finishes a token.
    #[test]
    fn typing_anything_else_leaves_the_indent_alone() {
        for (text, typed, want) in [
            ("if (x) {\n    foo(", ")", "if (x) {\n    foo()"),
            // `case` is the reason this is idempotent rather than edge-triggered:
            // `case\b` matches before the `:` arrives, so it moves on the `e`
            // and must not move again afterwards.
            ("if (x) {\n    case 1", ":", "if (x) {\n    case 1:"),
            // A brace that is not at the front of a line is not a line closing
            // anything: the patterns are anchored, and this is what they buy.
            ("if (x) {\n    foo({", "}", "if (x) {\n    foo({}"),
        ] {
            let at = text.chars().count();
            let (out, _) = at_carets_of(
                text,
                &[(at, at)],
                EditOp::Insert(typed.into()),
                Some(c_rules()),
            );
            assert_eq!(out, want, "typing {typed:?} after {text:?}");
        }
    }

    /// Return in a list carries the marker down — in Markdown, where nothing
    /// in the language's own rules says a list is a list, and at every caret.
    #[test]
    fn return_in_a_list_writes_the_next_item() {
        let (text, carets) = at_carets("- one\n", &[(5, 5)], EditOp::Newline);
        assert_eq!(text, "- one\n- \n");
        assert_eq!(carets, vec![(8, 8)], "the caret is after the new marker");

        let (text, _) = at_carets("  1. first\n", &[(10, 10)], EditOp::Newline);
        assert_eq!(text, "  1. first\n  2. \n", "and a number counts on");

        let (text, _) = at_carets("- [x] done\n", &[(10, 10)], EditOp::Newline);
        assert_eq!(text, "- [x] done\n- [ ] \n", "a box comes back unticked");

        // Two items, two carets, one Return: the third rule, and the thing a
        // feature written for `view.cursor()` would get wrong.
        let (text, _) = at_carets("- a\n- b\n", &[(3, 3), (7, 7)], EditOp::Newline);
        assert_eq!(text, "- a\n- \n- b\n- \n");
    }

    /// An item with nothing in it ends the list rather than opening another
    /// empty one under it: the marker comes off and the caret stays.
    #[test]
    fn return_on_an_empty_item_ends_the_list() {
        let (text, carets) = at_carets("- one\n  - \n", &[(10, 10)], EditOp::Newline);
        assert_eq!(text, "- one\n\n");
        assert_eq!(carets, vec![(6, 6)], "back at the start of the line it was on");
    }

    /// A list is a list in prose and is not one in code, which is what decides
    /// between the marker and the language's own answer about the indent.
    ///
    /// YAML is the case that made the rule: it looks more like a list than
    /// anything else and is least like one — the line after `- name: foo` is
    /// `  image: bar`, never another `- `.
    #[test]
    fn a_list_is_a_list_in_prose_and_not_in_code() {
        let yaml = crate::syntax::SyntaxRules {
            comments: crate::syntax::Comments { line: vec!["# ".into()], ..Default::default() },
            increase_indent: Some(r"^.*[:\[{]\s*$".into()),
            indent_parens: true,
            text_scope: false,
            ..Default::default()
        };
        let (text, _) = at_carets_of("- name: foo\n", &[(11, 11)], EditOp::Newline, Some(yaml.clone()));
        assert_eq!(text, "- name: foo\n\n", "no marker: this is a sequence, not a list");
        let (text, _) = at_carets_of("- key:\n", &[(6, 6)], EditOp::Newline, Some(yaml));
        assert_eq!(text, "- key:\n    \n", "and the language's own answer stands");

        // Markdown answers through HTML's patterns, which know about braces and
        // tags and nothing about lists. The marker is what this line is.
        let markdown = crate::syntax::SyntaxRules {
            comments: crate::syntax::Comments { block: Some(("<!-- ".into(), " -->".into())), ..Default::default() },
            increase_indent: Some(r##"^.*\{[^}"']*$"##.into()),
            decrease_indent: Some(r"^\s*\}".into()),
            text_scope: true,
            ..Default::default()
        };
        let (text, _) = at_carets_of(
            "- foo {\n",
            &[(7, 7)],
            EditOp::Newline,
            Some(markdown.clone()),
        );
        assert_eq!(text, "- foo {\n- \n", "an item, not a block opening");
        // And a line of that file which is not an item still indents.
        let (text, _) =
            at_carets_of("foo {\n", &[(5, 5)], EditOp::Newline, Some(markdown));
        assert_eq!(text, "foo {\n    \n");
    }

    /// Every one of them is a switch, and off means the keystroke does what it
    /// did before any of this was read: Return carries the indent down, a `}`
    /// lands where it was typed, a list is a line like any other.
    #[test]
    fn the_automatic_edits_can_each_be_turned_off() {
        use crate::user::settings::AutoEdits;

        let no_lists = AutoEdits { lists: false, ..AutoEdits::ALL };
        let (text, _) = at_carets_auto("  - one\n", &[(7, 7)], EditOp::Newline, None, no_lists);
        assert_eq!(text, "  - one\n  \n", "the indent, and nothing else");

        let no_indent = AutoEdits { indent: false, ..AutoEdits::ALL };
        let (text, _) = at_carets_auto(
            "    if (x) {\n",
            &[(12, 12)],
            EditOp::Newline,
            Some(c_rules()),
            no_indent,
        );
        assert_eq!(text, "    if (x) {\n    \n", "no step in, and no closing brace written");

        let no_blocks = AutoEdits { close_blocks: false, ..AutoEdits::ALL };
        let (text, _) = at_carets_auto(
            "if (x) {}\n",
            &[(8, 8)],
            EditOp::Newline,
            Some(c_rules()),
            no_blocks,
        );
        assert_eq!(text, "if (x) {\n    }\n", "indented, and the brace stays put");

        // The counting half, which is not a pattern: Rust indents after an
        // unclosed `(` because `indentParens` says so, and this is that flag
        // taken back.
        let rust = crate::syntax::SyntaxRules {
            increase_indent: Some(r##"^.*\{[^}"']*$"##.into()),
            indent_parens: true,
            ..Default::default()
        };
        let no_brackets = AutoEdits { brackets: false, ..AutoEdits::ALL };
        let (text, _) = at_carets_auto(
            "foo(a,\n",
            &[(6, 6)],
            EditOp::Newline,
            Some(rust.clone()),
            no_brackets,
        );
        assert_eq!(text, "foo(a,\n\n", "no step in for the open bracket");
        let (text, _) =
            at_carets_auto("foo(a,\n", &[(6, 6)], EditOp::Newline, Some(rust), AutoEdits::ALL);
        assert_eq!(text, "foo(a,\n    \n", "and with it on, one step");

        let flat = "a\n  b\n";
        let no_paste = AutoEdits { reindent_paste: false, ..AutoEdits::ALL };
        let (text, _) = at_carets_auto(
            "if (x) {\n    ",
            &[(13, 13)],
            EditOp::PasteIndented(flat.to_string()),
            Some(c_rules()),
            no_paste,
        );
        assert_eq!(text, "if (x) {\n    a\n  b\n", "exactly what was copied");

        let no_dedent = AutoEdits { dedent: false, ..AutoEdits::ALL };
        let (text, _) = at_carets_auto(
            "if (x) {\n    foo();\n    ",
            &[(24, 24)],
            EditOp::Insert("}".into()),
            Some(c_rules()),
            no_dedent,
        );
        assert_eq!(text, "if (x) {\n    foo();\n    }", "left where it was typed");
    }

    /// The file's own answer beats the language's, and the language's answers
    /// a file that has none. Both together are `AppState::indent_tabs`, which
    /// is the only place they meet.
    #[test]
    fn a_file_that_says_nothing_indents_the_way_its_language_does() {
        let mut state = AppState::default();
        state.settings_mut().indent_by_syntax.insert(
            "Go".into(),
            crate::user::settings::SyntaxIndent { tabs: Some(true), width: Some(8) },
        );
        let mut doc = Document::new(None, Rope::from_str("package main\n"));
        doc.syntax = Some(std::sync::Arc::from("Go"));
        assert_eq!(doc.indent.tabs, None, "nothing in it is indented");
        assert!(state.indent_tabs(&doc), "so Go answers");
        assert_eq!(state.tab_width(&doc), 8);

        // The same file with something indented in it says so itself, and that
        // is the end of the question.
        let mut spaced = Document::new(None, Rope::from_str("func f() {\n    return\n}\n"));
        spaced.syntax = Some(std::sync::Arc::from("Go"));
        assert_eq!(spaced.indent.tabs, Some(false), "read off the file");
        assert!(!state.indent_tabs(&spaced), "and the language does not argue");
        assert_eq!(state.tab_width(&spaced), 4, "nor about how wide it is");

        // A language nobody has said anything about, and spaces where nobody
        // has an opinion at all.
        doc.syntax = Some(std::sync::Arc::from("Rust"));
        assert!(!state.indent_tabs(&doc));
        assert_eq!(state.tab_width(&doc), state.settings().tab_width);
    }

    /// The indent above is not always a whole number of this file's steps — a
    /// file indented two columns wide against a four-column tab stop, or one
    /// indented with tabs that was read as spaces. One character comes off, not
    /// all of them: dedenting by less than a step is a Shift+Tab away from
    /// right, and dropping a tab-indented line to column one throws away
    /// somebody's nesting.
    #[test]
    fn a_dedent_takes_a_step_off_and_never_the_whole_indent() {
        let mut doc = Document::new(None, Rope::from_str("if (x) {\n\t\tfoo();\n\t\t"));
        // Tabs in the file, four spaces as the step: nothing about `\t\t` ends
        // in one, and the answer is one tab out rather than column one.
        doc.indent.tabs = Some(false);
        doc.syntax_rules = Some(std::sync::Arc::new(c_rules()));
        let at = doc.text.len_chars();
        let caret = Caret { anchor: at, cursor: at, goal_col: None, primary: true };
        let prefs = test_prefs(&doc, crate::user::settings::AutoEdits::ALL, doc.syntax_rules.as_deref().cloned());
        apply_at_carets(
            &mut doc,
            &fold::Folds::default(),
            &[caret],
            &EditOp::Insert("}".into()),
            &prefs,
        )
        .unwrap();
        assert_eq!(doc.text.to_string(), "if (x) {\n\t\tfoo();\n\t}");
    }

    /// Text that begins with a space — a completion, an IME commit — must not
    /// leave the indent edit describing characters the buffer does not have
    /// there. `removed` is taken from the rope, never from the text about to go
    /// into it.
    #[test]
    fn an_insert_that_starts_with_a_space_still_matches_the_buffer() {
        let (text, _) = at_carets_of(
            "if (x) {\n    foo();\n    ",
            &[(24, 24)],
            EditOp::Insert(" }".into()),
            Some(c_rules()),
        );
        assert_eq!(text, "if (x) {\n    foo();\n }");
    }

    /// And with no language to ask, typing is typing. A plain text file must not
    /// grow indentation rules from anywhere.
    #[test]
    fn typing_a_brace_with_no_rules_is_just_a_brace() {
        let (text, _) = at_carets_of("{\n    ", &[(6, 6)], EditOp::Insert("}".into()), None);
        assert_eq!(text, "{\n    }");
    }

    /// A braceless `if (x)` hangs an indent on **one** line, and the line after
    /// that comes back out. That is the whole difference between
    /// `bracketIndentNextLinePattern` and `increaseIndentPattern`, and treating
    /// the two the same left every line after a braceless `if` indented forever.
    #[test]
    fn a_hanging_indent_comes_back_out_on_the_line_after_it() {
        // The statement is indented for the `if`.
        let (text, _) = at_carets_of("if (x)\n", &[(6, 6)], EditOp::Newline, Some(c_rules()));
        assert_eq!(text, "if (x)\n    \n");
        // And the line after the statement is not.
        let (text, carets) = at_carets_of(
            "if (x)\n    foo();\n",
            &[(17, 17)],
            EditOp::Newline,
            Some(c_rules()),
        );
        assert_eq!(text, "if (x)\n    foo();\n\n");
        assert_eq!(carets, [(18, 18)], "at the start of the new line");
    }

    /// But only when the indent it is coming back out of is the one we hung
    /// there. Anything else the user typed, and a pattern two lines up is no
    /// reason to undo somebody's own indentation.
    #[test]
    fn a_hanging_indent_does_not_undo_an_indent_of_the_users() {
        let (text, _) = at_carets_of(
            "if (x)\n        foo();\n",
            &[(21, 21)],
            EditOp::Newline,
            Some(c_rules()),
        );
        assert_eq!(text, "if (x)\n        foo();\n        \n");
    }

    /// The block comment as a command of its own, which is the only way to reach
    /// it in a language that has a line comment too.
    #[test]
    fn the_block_comment_command_wraps_and_unwraps() {
        let (text, _) = at_carets_of("let x = 1;\n", &[(0, 0)], EditOp::ToggleBlockComment, Some(c_rules()));
        assert_eq!(text, "/* let x = 1; */\n");
        let (text, _) = at_carets_of("/* let x = 1; */\n", &[(0, 0)], EditOp::ToggleBlockComment, Some(c_rules()));
        assert_eq!(text, "let x = 1;\n");
    }

    /// Asking for the other style on lines that are already commented *swaps*
    /// the style rather than commenting the comment.
    ///
    /// Both ways round, and in one edit each: the wrapper comes off as the
    /// marker goes on, so it is one step of undo for the one thing that was
    /// asked for.
    #[test]
    fn asking_for_the_other_style_swaps_it() {
        // Four lines asked to be a block comment are *one* block comment —
        // four of them is what the user was trying to get away from.
        let (text, _) = at_carets_of(
            "// a\n// b\n",
            &[(0, 9)],
            EditOp::ToggleBlockComment,
            Some(c_rules()),
        );
        assert_eq!(text, "/* a\nb */\n", "line comments were wrapped, not swapped");

        // And back: the two ends come off the two lines that carry them, and
        // every line takes the marker.
        let (text, _) = at_carets_of(
            "/* a\nb */\n",
            &[(0, 9)],
            EditOp::ToggleComment,
            Some(c_rules()),
        );
        assert_eq!(text, "// a\n// b\n", "the comment across the lines was not swapped");

        // A comment per line — what commenting them one at a time leaves —
        // swaps the same way.
        let (text, _) = at_carets_of(
            "/* a */\n/* b */\n",
            &[(0, 15)],
            EditOp::ToggleComment,
            Some(c_rules()),
        );
        assert_eq!(text, "// a\n// b\n", "wrapped lines were prefixed, not swapped");
    }

    /// A line the language's *line* marker happens to open — Lua's `--` and
    /// `--[[` — is what it is wrapped as, not what it starts with. Otherwise
    /// asking for a block comment would wrap one that is already one.
    #[test]
    fn a_wrapped_line_is_wrapped_even_when_its_marker_starts_it() {
        let lua = crate::syntax::SyntaxRules {
            comments: crate::syntax::Comments { line: vec!["-- ".into()], block: Some(("--[[".into(), "]]".into())), ..Default::default() },
            ..Default::default()
        };
        let (text, _) = at_carets_of(
            "--[[ a ]]\n",
            &[(0, 0)],
            EditOp::ToggleBlockComment,
            Some(lua.clone()),
        );
        assert_eq!(text, "a\n", "a wrapped line was wrapped again");
        let (text, _) =
            at_carets_of("--[[ a ]]\n", &[(0, 0)], EditOp::ToggleComment, Some(lua));
        assert_eq!(text, "-- a\n", "the block was not swapped for the line marker");
    }

    /// A paste of one line per caret is a column coming home, and it stays one
    /// with `paste_indents` on — which turns every paste into the laid-out
    /// kind, and would otherwise have handed each caret the whole clipboard.
    #[test]
    fn a_line_per_caret_is_still_a_line_per_caret_when_pastes_indent() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        // The preference this is about: Ctrl+V lays the text out, and a column
        // of lines is still a column.
        state.settings.paste_indents = true;
        let doc = state
            .docs
            .insert(Document::new(None, Rope::from_str("a\nb\n")));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        let view = state.views.get_mut(&tab).unwrap();
        view.set_carets(vec![
            Caret { anchor: 0, cursor: 0, goal_col: None, primary: true },
            Caret { anchor: 2, cursor: 2, goal_col: None, primary: false },
        ]);
        state.apply(Action::Edit { tab, op: EditOp::Paste("x\ny".into()) }, &w);
        assert_eq!(
            state.docs[doc].text.to_string(),
            "xa\nyb\n",
            "each caret did not take its own line"
        );
    }

    /// Two carets in different states are two answers: the toggle is decided
    /// per caret, and the caption — which is one word for both — says nothing
    /// rather than saying one of them.
    #[test]
    fn two_carets_in_different_states_each_get_their_own_answer() {
        let (text, _) = at_carets_of(
            "// a\nb\n",
            &[(0, 0), (5, 5)],
            EditOp::ToggleComment,
            Some(c_rules()),
        );
        assert_eq!(text, "a\n// b\n", "the carets were given one answer between them");

        let mut state = AppState::default();
        let doc = state
            .docs
            .insert(Document::new(None, Rope::from_str("// a\nb\n")));
        state.docs[doc].syntax_rules = Some(std::sync::Arc::new(c_rules()));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        let view = state.views.get_mut(&tab).unwrap();
        view.set_carets(vec![
            Caret { anchor: 0, cursor: 0, goal_col: None, primary: true },
            Caret { anchor: 5, cursor: 5, goal_col: None, primary: false },
        ]);
        assert_eq!(state.comment_caption(tab, false), None, "one word said two things");

        // Both on the same footing again, and there is one thing to say.
        let view = state.views.get_mut(&tab).unwrap();
        view.set_carets(vec![Caret { anchor: 0, cursor: 0, goal_col: None, primary: true }]);
        assert_eq!(
            state.comment_caption(tab, false).as_deref(),
            Some("Uncomment Lines")
        );
    }

    /// The two pastes that say which they are do it whatever the preference
    /// says, which is what makes the preference only about Ctrl+V.
    #[test]
    fn the_two_pastes_are_obeyed_over_the_preference() {
        let (w, _rx) = Workers::new();
        let block = "void f() {\ng();\n}";
        for indent in [false, true] {
            let mut state = AppState::default();
            // Set the *other* way round, so what lands can only be the note.
            state.settings.paste_indents = !indent;
            let doc = state
                .docs
                .insert(Document::new(None, Rope::from_str("\n")));
            state.docs[doc].syntax_rules = Some(std::sync::Arc::new(c_rules()));
            state.open_doc_tab(doc);
            let tab = state.active_tab_id().unwrap();
            state.paste_indent = Some((tab, indent));
            state.apply(Action::Edit { tab, op: EditOp::Paste(block.into()) }, &w);
            let wanted = match indent {
                true => "void f() {\n    g();\n}\n",
                false => "void f() {\ng();\n}\n",
            };
            assert_eq!(
                state.docs[doc].text.to_string(),
                wanted,
                "the preference talked over the command"
            );
        }
    }

    /// The caption on the two menu rows says what those rows are about to do,
    /// and it is worked out from the same shape the edit is.
    #[test]
    fn the_comment_rows_say_what_they_will_do() {
        let mut state = AppState::default();
        let doc = state
            .docs
            .insert(Document::new(None, Rope::from_str("let x = 1;\n")));
        state.docs[doc].syntax_rules = Some(std::sync::Arc::new(c_rules()));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();

        let says = |state: &AppState| {
            (
                state.comment_caption(tab, false).unwrap(),
                state.comment_caption(tab, true).unwrap(),
            )
        };
        assert_eq!(says(&state), ("Comment Lines".into(), "Comment Block".into()));

        state.docs[doc].text = Rope::from_str("// let x = 1;\n");
        assert_eq!(
            says(&state),
            ("Uncomment Lines".into(), "Convert To Block Comment".into())
        );

        state.docs[doc].text = Rope::from_str("/* let x = 1; */\n");
        assert_eq!(
            says(&state),
            ("Convert To Line Comment".into(), "Uncomment Block".into())
        );

        // Nothing to comment is nothing to say: the row keeps the caption the
        // menu file gave it.
        state.docs[doc].text = Rope::from_str("\n");
        assert_eq!(state.comment_caption(tab, false), None);
        assert_eq!(state.comment_caption(tab, true), None);
    }

    /// And a language with no block comment at all — Python, every shell — has
    /// nothing the command could mean, so it is no edit rather than a guess.
    #[test]
    fn the_block_comment_command_does_nothing_without_one() {
        let rules = crate::syntax::SyntaxRules {
            comments: crate::syntax::Comments { line: vec!["# ".into()], ..Default::default() },
            ..Default::default()
        };
        let mut doc = Document::new(None, Rope::from_str("x = 1\n"));
        doc.syntax_rules = Some(std::sync::Arc::new(rules));
        let caret = Caret { anchor: 0, cursor: 0, goal_col: None, primary: true };
        let prefs = test_prefs(&doc, crate::user::settings::AutoEdits::ALL, doc.syntax_rules.as_deref().cloned());
        assert!(
            apply_at_carets(
                &mut doc,
                &fold::Folds::default(),
                &[caret],
                &EditOp::ToggleBlockComment,
                &prefs,
            )
            .is_none()
        );
        assert_eq!(doc.text.to_string(), "x = 1\n");
    }

    /// And with nothing to say about indentation — a plain text file, or the
    /// frames before the colourer has answered — the new line starts where the
    /// one above it starts. That is what the editor has always done.
    #[test]
    fn return_copies_the_indent_when_the_language_has_no_rule() {
        let (text, _) = at_carets_of("    plain\n", &[(9, 9)], EditOp::Newline, None);
        assert_eq!(text, "    plain\n    \n");
    }

    fn typed(text: &str, at: usize, c: &str) -> (String, Vec<(usize, usize)>) {
        at_carets(text, &[(at, at)], EditOp::Insert(c.into()))
    }

    #[test]
    fn a_bracket_or_quote_is_typed_in_pairs() {
        assert_eq!(typed("f\n", 1, "("), ("f()\n".into(), vec![(2, 2)]));
        assert_eq!(typed("a = ;\n", 4, "\""), ("a = \"\";\n".into(), vec![(5, 5)]));
        // Before a word it is one character: the pair would split the word.
        assert_eq!(typed("f x\n", 2, "(").0, "f (x\n");
        // The closer after it has no opener yet: this is the one.
        assert_eq!(typed("f a]\n", 3, "[").0, "f a[]\n");
        assert_eq!(typed("[a, ]\n", 4, "[").0, "[a, []]\n");
        // After a word a quote is an apostrophe, and after `&` a lifetime.
        assert_eq!(typed("don\n", 3, "'").0, "don'\n");
        assert_eq!(typed("&\n", 1, "'").0, "&'\n");
        // Inside a string open on the line, a quote closes it.
        assert_eq!(typed("\"ab \n", 4, "\"").0, "\"ab \"\n");
        assert_eq!(typed("\"a\\\" \n", 5, "\"").0, "\"a\\\" \"\n", "an escaped quote opens nothing");
        // Off, nothing pairs.
        let off = crate::user::settings::AutoEdits { pairs: false, ..crate::user::settings::AutoEdits::ALL };
        assert_eq!(at_carets_auto("f\n", &[(1, 1)], EditOp::Insert("(".into()), None, off).0, "f(\n");
    }

    /// The indentation repeated is what is left of the caret; the rest is
    /// already on its way down with the line.
    #[test]
    fn a_newline_inside_the_indentation_does_not_double_it() {
        assert_eq!(at_carets("        a\n", &[(0, 0)], EditOp::Newline).0, "\n        a\n");
        assert_eq!(at_carets("        a\n", &[(4, 4)], EditOp::Newline).0, "    \n        a\n");
        assert_eq!(at_carets("    a\n", &[(5, 5)], EditOp::Newline).0, "    a\n    \n");
    }

    #[test]
    fn lines_that_end_in_a_carriage_return_move_and_sort_as_lines() {
        assert_eq!(at_carets("a\rb", &[(0, 0)], EditOp::MoveLines { down: true }).0, "b\ra");
        assert_eq!(at_carets("a\rb", &[(2, 2)], EditOp::MoveLines { down: false }).0, "b\ra");
        assert_eq!(at_carets("b\ra\r", &[(0, 0)], EditOp::SortLines).0, "a\rb\r");
        assert_eq!(at_carets("a\rb", &[(2, 2)], EditOp::Transpose(Transpose::Lines)).0, "b\ra");
        assert_eq!(at_carets("a\rb", &[(0, 0)], EditOp::DuplicateLines).0, "a\ra\rb");
    }

    #[test]
    fn converting_indentation_keeps_every_caret_on_its_character() {
        let (text, carets) = at_carets("\ta\n\tb\n\tc\n", &[(1, 1), (4, 4)], EditOp::ConvertIndent { tabs: false });
        assert_eq!(text, "    a\n    b\n    c\n");
        assert_eq!(carets, vec![(4, 4), (10, 10)]);
    }

    #[test]
    fn a_word_right_stops_before_a_line_ending_of_two_characters() {
        let text = Rope::from_str("foo\r\nbar\r\n");
        assert_eq!(word_right(&text, 0, ""), 3);
        assert_eq!(word_right(&Rope::from_str("foo\nbar"), 0, ""), 3);
    }

    #[test]
    fn a_closer_already_there_is_stepped_over() {
        assert_eq!(typed("f()\n", 2, ")"), ("f()\n".into(), vec![(3, 3)]));
        assert_eq!(typed("\"ab\"\n", 3, "\""), ("\"ab\"\n".into(), vec![(4, 4)]));
        assert_eq!(typed("f(]\n", 2, ")").0, "f()]\n");
    }

    #[test]
    fn backspace_between_an_empty_pair_takes_both() {
        assert_eq!(at_carets("f()\n", &[(2, 2)], EditOp::Backspace), ("f\n".into(), vec![(1, 1)]));
        assert_eq!(at_carets("\"\"\n", &[(1, 1)], EditOp::Backspace).0, "\n");
        // Between two strings it is one quote: `"a"|"b"`.
        assert_eq!(at_carets("\"a\"\"b\"\n", &[(3, 3)], EditOp::Backspace).0, "\"a\"b\"\n");
        assert_eq!(at_carets("(x)\n", &[(2, 2)], EditOp::Backspace).0, "()\n");
    }

    #[test]
    fn a_selection_typed_over_with_a_bracket_is_wrapped_at_every_caret() {
        let (text, carets) =
            at_carets("ab cd\n", &[(0, 2), (5, 3)], EditOp::Insert("(".into()));
        assert_eq!(text, "(ab) (cd)\n");
        // Still selected inside.
        assert_eq!(carets, vec![(1, 3), (6, 8)]);
        let (text, _) = at_carets("ab\n", &[(0, 2)], EditOp::Insert("x".into()));
        assert_eq!(text, "x\n", "a letter still replaces");
    }

    #[test]
    fn every_caret_gets_its_own_uuid() {
        let (mut state, w, tab) = with_a_file();
        if let Some(view) = state.views.get_mut(&tab) {
            view.set_carets(vec![
                Caret { anchor: 0, cursor: 0, goal_col: None, primary: true },
                Caret { anchor: 3, cursor: 7, goal_col: None, primary: false },
            ]);
        }
        state.apply(Action::InsertUuid(tab), &w);
        let doc = state.views[&tab].doc;
        let text = state.docs[doc].text.to_string();
        let first = &text[..36];
        let second = &text[39..75];
        assert_ne!(first, second);
        for uuid in [first, second] {
            assert_eq!(uuid.as_bytes()[14], b'4', "{uuid}");
            assert_eq!(uuid.matches('-').count(), 4, "{uuid}");
        }
        assert!(text.ends_with("() {}\n"), "the selection was replaced: {text}");
    }

    #[test]
    fn transposing_swaps_what_is_either_side_of_the_caret() {
        let chars = || EditOp::Transpose(Transpose::Chars);
        assert_eq!(at_carets("abc\n", &[(1, 1)], chars()), ("bac\n".into(), vec![(2, 2)]));
        // At the end of a line the two before the caret, and the caret stays.
        assert_eq!(at_carets("abc\n", &[(3, 3)], chars()), ("acb\n".into(), vec![(3, 3)]));
        // Never across a line break.
        assert!(apply("ab\ncd", 3..3, chars()).is_none());
        assert!(apply("a\nb", 1..1, chars()).is_none());
        // One grapheme is one character here.
        assert_eq!(apply("e\u{301}x", 2..2, chars()).unwrap(), "xe\u{301}");
        // Every caret swaps its own pair.
        assert_eq!(at_carets("ab\ncd\n", &[(1, 1), (4, 4)], chars()).0, "ba\ndc\n");
    }

    /// Selections at several carets rotate, and stay selected so it can go round
    /// again; a bracket handed on is text, not a keystroke that wraps.
    #[test]
    fn transposing_selections_rotates_them() {
        let chars = || EditOp::Transpose(Transpose::Chars);
        let (text, carets) = at_carets("one two three", &[(0, 3), (4, 7), (8, 13)], chars());
        assert_eq!(text, "three one two");
        assert_eq!(carets, [(0, 5), (6, 9), (10, 13)]);
        assert_eq!(at_carets("( x )", &[(0, 1), (4, 5)], chars()).0, ") x (");
        // One selection has nothing to swap with.
        assert!(apply("abc", 0..2, chars()).is_none());
    }

    #[test]
    fn transposing_words_swaps_with_the_next_word() {
        let words = || EditOp::Transpose(Transpose::Words);
        // Inside a word, or before one: that word and the next, caret after both.
        assert_eq!(at_carets("foo bar baz", &[(1, 1)], words()), ("bar foo baz".into(), vec![(7, 7)]));
        assert_eq!(at_carets("foo bar baz", &[(4, 4)], words()), ("bar foo baz".into(), vec![(7, 7)]));
        // What is between them stays between them.
        assert_eq!(apply("a, b", 0..0, words()).unwrap(), "b, a");
        // At the end of a line, the last two.
        assert_eq!(apply("foo bar baz\n", 11..11, words()).unwrap(), "foo baz bar\n");
        // One word on the line has nothing to swap with, and the next line is
        // not asked.
        assert!(apply("foo\nbar", 1..1, words()).is_none());
    }

    #[test]
    fn transposing_lines_moves_the_line_above_below() {
        let lines = || EditOp::Transpose(Transpose::Lines);
        assert_eq!(at_carets("a\nb\nc\n", &[(2, 2)], lines()), ("b\na\nc\n".into(), vec![(4, 4)]));
        // A block of lines takes the one above below all of it.
        assert_eq!(at_carets("a\nb\nc\nd\n", &[(2, 5)], lines()).0, "b\nc\na\nd\n");
        // The file ends as it did: without a terminator, still without one.
        assert_eq!(at_carets("a\nb", &[(2, 2)], lines()), ("b\na".into(), vec![(3, 3)]));
        assert!(apply("a\nb\n", 0..0, lines()).is_none());
    }

    #[test]
    fn joining_lines_leaves_one_space_where_the_break_was() {
        assert_eq!(at_carets("a  \n   b\nc\n", &[(0, 0)], EditOp::JoinLines), ("a b\nc\n".into(), vec![(1, 1)]));
        // A selection joins every line it touches.
        assert_eq!(at_carets("a\n b\n  c\nd\n", &[(0, 6)], EditOp::JoinLines).0, "a b c\nd\n");
        // Nothing against an empty side.
        assert_eq!(apply("a\n\nb", 0..0, EditOp::JoinLines).unwrap(), "a\nb");
        // The last line has nothing to pull up, and the file keeps its newline.
        assert_eq!(apply("a\nb", 0..0, EditOp::JoinLines).unwrap(), "a b");
        assert!(apply("a\n", 0..0, EditOp::JoinLines).is_none());
        assert!(apply("a\nb\n", 2..2, EditOp::JoinLines).is_none());
        // Every caret joins its own line; two on one line join it once.
        assert_eq!(at_carets("a\nb\nc\nd\n", &[(0, 0), (4, 4)], EditOp::JoinLines).0, "a b\nc d\n");
        assert_eq!(at_carets("ab\nc\nd\n", &[(0, 0), (1, 1)], EditOp::JoinLines).0, "ab c\nd\n");
    }

    /// Each conflict a caret is in takes the side asked for once, however many
    /// carets are in it; a caret in no conflict stays where it was.
    #[test]
    fn a_conflict_takes_one_side_once_per_conflict() {
        use conflict::Keep;
        let text = "<<<<<<< H\nm1\n=======\nt1\n>>>>>>> x\nkeep\n<<<<<<< H\nm2\n=======\nt2\n>>>>>>> x\n";
        let second = text.find("m2").unwrap();
        let outside = text.find("keep").unwrap();
        let (out, carets) = at_carets(text, &[(10, 10), (17, 17), (outside, outside), (second, second)], EditOp::Conflict(Keep::Theirs));
        assert_eq!(out, "t1\nkeep\nt2\n");
        assert_eq!(carets.len(), 4, "no caret is dropped");
        assert_eq!(carets[2], (3, 3), "the caret outside moved with its text");
        assert_eq!(at_carets(text, &[(0, 0)], EditOp::Conflict(Keep::Both)).0, "m1\nt1\nkeep\n<<<<<<< H\nm2\n=======\nt2\n>>>>>>> x\n");
        assert!(apply("plain\n", 0..0, EditOp::Conflict(Keep::Mine)).is_none());
    }

    #[test]
    fn deleting_forward_and_to_the_ends_of_the_line() {
        let forward = || EditOp::DeleteWord { forward: true };
        assert_eq!(at_carets("foo bar", &[(0, 0)], forward()), (" bar".into(), vec![(0, 0)]));
        assert_eq!(apply("foo bar", 3..3, forward()).unwrap(), "foo");
        assert_eq!(apply("a.b", 1..1, forward()).unwrap(), "ab");
        assert!(apply("foo", 3..3, forward()).is_none());
        assert_eq!(apply("foo bar", 1..1, EditOp::DeleteWord { forward: false }).unwrap(), "oo bar");

        let start = || EditOp::DeleteToLine { end: false };
        let end = || EditOp::DeleteToLine { end: true };
        assert_eq!(at_carets("x\n  abc\n", &[(5, 5)], start()), ("x\nbc\n".into(), vec![(2, 2)]));
        assert_eq!(apply("abc\r\ndef", 1..1, end()).unwrap(), "a\r\ndef");
        assert!(apply("abc\n", 0..0, start()).is_none());
        assert!(apply("abc\n", 3..3, end()).is_none());
        // A selection is what goes, whichever of them it is.
        assert_eq!(apply("abcdef", 1..3, end()).unwrap(), "adef");
        // Each caret its own line.
        assert_eq!(at_carets("ab\ncd\n", &[(1, 1), (4, 4)], end()).0, "a\nc\n");
    }

    /// The pair goes round the selection, or round what is on the line, and a
    /// caret on each name means what is typed next renames both.
    #[test]
    fn wrapping_in_a_tag_puts_a_caret_on_each_name() {
        let wrap = |tag: &str| EditOp::WrapInTag(tag.into());
        let (text, carets) = at_carets("x hello y", &[(2, 7)], wrap("p"));
        assert_eq!(text, "x <p>hello</p> y");
        assert_eq!(carets, [(3, 4), (12, 13)]);
        let (text, carets) = at_carets("  hi  \n", &[(0, 0)], wrap("div class=\"a\""));
        assert_eq!(text, "  <div class=\"a\">hi</div>  \n");
        assert_eq!(carets, [(3, 6), (21, 24)]);
        assert_eq!(at_carets("\n", &[(0, 0)], wrap("p")), ("<p></p>\n".into(), vec![(1, 2), (5, 6)]));
        // Every caret wraps its own, and they each keep both names.
        let (text, carets) = at_carets("a\nb\n", &[(0, 1), (2, 3)], wrap("i"));
        assert_eq!(text, "<i>a</i>\n<i>b</i>\n");
        assert_eq!(carets, [(1, 2), (6, 7), (10, 11), (15, 16)]);
    }

    #[test]
    fn numbers_count_down_the_carets() {
        let (mut state, w, tab) = with_a_file();
        if let Some(view) = state.views.get_mut(&tab) {
            view.set_carets(vec![
                Caret { anchor: 0, cursor: 0, goal_col: None, primary: true },
                Caret { anchor: 3, cursor: 7, goal_col: None, primary: false },
                Caret { anchor: 12, cursor: 12, goal_col: None, primary: false },
            ]);
        }
        let action = Command::InsertNumbers { start: 9, step: -4 }
            .to_action_for(&state, &crate::keymap::command::Target::None)
            .unwrap();
        state.apply(action, &w);
        let doc = state.views[&tab].doc;
        assert_eq!(state.docs[doc].text.to_string(), "9fn 5() {}1\n");
    }

    /// Up and down keep the place on the screen, not the count of characters:
    /// a tab is one and a wide character is half of what it looks.
    #[test]
    fn up_and_down_stay_in_the_same_column_of_the_screen() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        state.docs.get_mut(doc).unwrap().text = Rope::from_str("\t\tpear\n        plum\n梨と李と桃\n\n\t\tfig\n");
        for wrap in [false, true] {
            let view = state.views.get_mut(&tab).unwrap();
            view.prefs.word_wrap = Some(wrap);
            view.cols = 40;
            // Before the `p` of `pear`, which is eight columns in.
            state.apply(Action::PlaceCursor { tab, pos: 2, extend: false }, &w);
            let mut places = Vec::new();
            for _ in 0..4 {
                state.apply(Action::MoveCursor { tab, motion: Motion::Down, extend: false }, &w);
                let at = state.views[&tab].cursor();
                let text = &state.docs[doc].text;
                let line = text.char_to_line(at);
                places.push((line, at - text.line_to_char(line)));
            }
            assert_eq!(places, [(1, 8), (2, 4), (3, 0), (4, 2)], "wrapped: {wrap}");
        }
        state.views.get_mut(&tab).unwrap().prefs.word_wrap = Some(false);
        state.apply(Action::PlaceCursor { tab, pos: 2, extend: false }, &w);
        for _ in 0..2 {
            state.apply(Action::AddCaretVertical { tab, down: true }, &w);
        }
        let starts: Vec<usize> = (0..3).map(|line| state.docs[doc].text.line_to_char(line)).collect();
        let columns: Vec<usize> = state.views[&tab].carets().iter().zip(starts).map(|(caret, start)| caret.cursor - start).collect();
        assert_eq!(columns, [2, 8, 4]);
    }

    /// Undone to look at how it was, saved there, and wanted back.
    /// The blanks a string ends its lines with are what it says.
    #[test]
    fn a_save_leaves_the_blanks_of_a_string() {
        let mut doc = Document::new(None, Rope::from_str("s = `a  \nb`;  \n"));
        assert_eq!(trailing_blanks(&doc).len(), 2, "nothing known of it");
        let stack = |scopes: &str| scopes.parse::<syntect::parsing::ScopeStack>().unwrap().as_slice().into();
        let span = |start, end, scope| crate::syntax::Span { start, end, scope };
        let map = crate::syntax::HighlightMap {
            lines: vec![Box::from([span(0, 4, 0), span(4, 8, 1)]), Box::from([span(0, 2, 1), span(2, 5, 0)])],
            stacks: vec![stack("source"), stack("source string")],
            ..Default::default()
        };
        assert!(doc.highlights.accept(0, map));
        let left: Vec<usize> = trailing_blanks(&doc).iter().map(|edit| edit.start).collect();
        assert_eq!(left, [12]);
    }

    #[test]
    fn what_was_undone_can_be_redone_after_a_save_that_tidies() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.settings_mut().trim_trailing_whitespace_on_save = true;
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        for typed in ["milk  \neggs", "\nbread"] {
            state.apply(Action::Edit { tab, op: EditOp::Paste(typed.into()) }, &w);
        }
        let text = |state: &AppState| state.docs[doc].text.to_string();
        state.apply(Action::Undo { tab }, &w);
        state.tidy_for_save(tab, doc, &w);
        assert_eq!(text(&state), "milk\neggs\n");
        state.apply(Action::Redo { tab }, &w);
        assert_eq!(text(&state), "milk  \neggs\nbread");
        for expected in ["milk\neggs\n", "milk  \neggs", ""] {
            state.apply(Action::Undo { tab }, &w);
            assert_eq!(text(&state), expected);
        }
        for expected in ["milk  \neggs", "milk\neggs\n", "milk  \neggs\nbread"] {
            state.apply(Action::Redo { tab }, &w);
            assert_eq!(text(&state), expected);
        }
    }

    /// Text of its own for each case: what it is indented with, and how wide.
    #[test]
    fn a_file_says_what_it_is_indented_with_and_how_wide() {
        let state = AppState::default();
        let read = |text: &str| {
            let doc = Document::new(None, Rope::from_str(text));
            (doc.indent.tabs, state.tab_width(&doc))
        };
        let own = state.settings().tab_width;
        assert_eq!(read("shop:\n  fruit:\n    - pear\n  bread: 1\n"), (Some(false), 2));
        assert_eq!(read("if a:\n   b()\n   if c:\n      d()\n"), (Some(false), 3));
        assert_eq!(read("a {\n        b {\n                c\n        }\n}\n"), (Some(false), 8));
        // A comment's stars are lined up with its first line, not indented.
        assert_eq!(read("/*\n * Pears.\n * And more of them.\n */\nvoid f() {\n\tg();\n}\n"), (Some(true), own));
        assert_eq!(read("/*\n * Pears.\n */\n"), (None, own));
        // One line of the other kind changes nothing.
        assert_eq!(read("a {\n    b\n\tc\n    d {\n        e\n    }\n}\n"), (Some(false), 4));
        // Arguments lined up under the first of them are no step.
        assert_eq!(read("def f():\n    g(a,\n      b)\n    if a:\n        h()\n        i(a,\n          b)\n    if b:\n        j()\n"), (Some(false), 4));
        // Lines that go in and never by a step say nothing about its width.
        assert_eq!(read("    a\n    b\n"), (Some(false), 4));
    }

    #[test]
    fn saving_ends_the_file_with_a_line_break_unless_its_language_says_not() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.settings_mut().trim_trailing_whitespace_on_save = true;
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        let set = |state: &mut AppState, text: &str| {
            state.docs.get_mut(doc).unwrap().text = Rope::from_str(text);
            state.docs.get_mut(doc).unwrap().touched = document::Touched::All;
        };

        set(&mut state, "a  \nb  ");
        state.tidy_for_save(tab, doc, &w);
        assert_eq!(state.docs[doc].text.to_string(), "a\nb\n");
        // Trimmed and ended in one step.
        assert_eq!(state.docs[doc].history.steps().len(), 1);
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "a  \nb  ");

        // In the file's own line ending, and never into an empty file.
        set(&mut state, "a");
        state.docs.get_mut(doc).unwrap().line_ending = document::LineEnding::Crlf;
        state.tidy_for_save(tab, doc, &w);
        assert_eq!(state.docs[doc].text.to_string(), "a\r\n");
        set(&mut state, "");
        state.tidy_for_save(tab, doc, &w);
        assert_eq!(state.docs[doc].text.to_string(), "");

        // Off in one language, and only there.
        state.docs.get_mut(doc).unwrap().syntax = Some("Odd".into());
        state.settings_mut().auto_edits_off.insert(
            "Odd".into(),
            vec![crate::user::settings::AutoEdits::FINAL_NEWLINE.into()],
        );
        set(&mut state, "a");
        state.tidy_for_save(tab, doc, &w);
        assert_eq!(state.docs[doc].text.to_string(), "a");
        state.docs.get_mut(doc).unwrap().syntax = Some("Other".into());
        state.tidy_for_save(tab, doc, &w);
        assert_eq!(state.docs[doc].text.to_string(), "a\r\n");

        // Two blanks at the end of a line of Markdown are a line break.
        state.docs.get_mut(doc).unwrap().syntax = Some("Markdown".into());
        set(&mut state, "a  \nb\r\n");
        state.tidy_for_save(tab, doc, &w);
        assert_eq!(state.docs[doc].text.to_string(), "a  \nb\r\n");
        state.toggle_auto_edit("Markdown".into(), crate::user::settings::AutoEdits::TRIM.into());
        state.tidy_for_save(tab, doc, &w);
        assert_eq!(state.docs[doc].text.to_string(), "a\nb\r\n");
    }

    /// Centring is asked of the frame, which knows how tall the view is; the
    /// carets are not moved to get there.
    #[test]
    fn centring_asks_the_view_to_put_its_caret_in_the_middle() {
        let (mut state, w, tab) = with_a_file();
        state.views.get_mut(&tab).unwrap().follow_cursor = false;
        let carets = state.views[&tab].carets().to_vec();
        state.apply(Action::CenterCaret { tab }, &w);
        let view = &state.views[&tab];
        assert!(view.follow_cursor && view.center_cursor);
        assert_eq!(view.carets(), carets.as_slice());
    }

    #[test]
    fn typing_lands_at_every_caret() {
        let (text, carets) = at_carets("ab\ncd\nef\n", &[(0, 0), (3, 3), (6, 6)], EditOp::Insert("X".into()));
        assert_eq!(text, "Xab\nXcd\nXef\n");
        // Each caret sits just past what it typed, in the new coordinates.
        assert_eq!(carets, [(1, 1), (5, 5), (9, 9)]);
    }

    /// Insertions of different lengths, so a fixed shift per caret would fail.
    #[test]
    fn replacing_selections_of_different_widths_keeps_the_carets_aligned() {
        let (text, carets) = at_carets(
            "aaaa bb cccccc\n",
            &[(0, 4), (5, 7), (8, 14)],
            EditOp::Insert("-".into()),
        );
        assert_eq!(text, "- - -\n");
        assert_eq!(carets, [(1, 1), (3, 3), (5, 5)]);
    }

    #[test]
    fn backspace_runs_at_every_caret() {
        let (text, _) = at_carets("ab\ncd\nef\n", &[(2, 2), (5, 5), (8, 8)], EditOp::Backspace);
        assert_eq!(text, "a\nc\ne\n");
    }

    /// Two carets on one line must not comment it out twice — the second pass
    /// would toggle it straight back in.
    #[test]
    fn a_line_operation_runs_once_per_line_not_once_per_caret() {
        let (text, _) = at_carets("aa\nbb\n", &[(0, 0), (1, 1)], EditOp::DuplicateLines);
        assert_eq!(text, "aa\naa\nbb\n");
        // Carets on separate lines each get their own copy.
        let (text, _) = at_carets("aa\nbb\n", &[(0, 0), (3, 3)], EditOp::DuplicateLines);
        assert_eq!(text, "aa\naa\nbb\nbb\n");
    }

    /// Select Line leaves the selection at the start of the next line, which is
    /// not one of the lines it chose.
    #[test]
    fn a_line_only_reached_by_the_selection_is_not_taken() {
        let one = |op| at_carets("b\na\nc\n", &[(0, 2)], op).0;
        assert_eq!(one(EditOp::DeleteLines), "a\nc\n");
        assert_eq!(one(EditOp::DuplicateLines), "b\nb\na\nc\n");
        assert_eq!(one(EditOp::MoveLines { down: true }), "a\nb\nc\n");
        assert_eq!(one(EditOp::Indent), "    b\na\nc\n");
        assert_eq!(at_carets("  b\n  a\n", &[(0, 4)], EditOp::Outdent).0, "b\n  a\n");
        assert_eq!(at_carets("c\nb\na\n", &[(0, 4)], EditOp::SortLines).0, "b\nc\na\n");
        assert_eq!(at_carets("c\nb\na\n", &[(2, 4)], EditOp::Transpose(Transpose::Lines)).0, "b\nc\na\n");
        assert_eq!(at_carets("a\nb\nc\n", &[(0, 4)], EditOp::JoinLines).0, "a b\nc\n");
        assert_eq!(at_carets("'a'\n'b'\n", &[(0, 4)], EditOp::SwapQuotes).0, "\"a\"\n'b'\n");
        assert_eq!(at_carets_of("a\nb\n", &[(0, 2)], EditOp::ToggleComment, Some(c_rules())).0, "// a\nb\n");
        assert_eq!(at_carets_of("a\nb\n", &[(0, 2)], EditOp::ToggleBlockComment, Some(c_rules())).0, "/* a */\nb\n");
    }

    /// So that the same key pressed again acts on the same lines.
    #[test]
    fn whole_line_commands_keep_every_selection_and_caret() {
        let down = || EditOp::MoveLines { down: true };
        assert_eq!(at_carets("a\nb\nc\nd\n", &[(0, 3)], down()), ("c\na\nb\nd\n".into(), vec![(2, 5)]));
        assert_eq!(at_carets("a\nb\nc", &[(0, 4)], down()), ("c\na\nb".into(), vec![(2, 5)]), "to the end of a file with no last newline");
        assert_eq!(at_carets("aa\nbb\nc\n", &[(1, 1), (4, 4)], down()), ("c\naa\nbb\n".into(), vec![(3, 3), (6, 6)]));
        assert_eq!(at_carets("a\nb\nc\n", &[(0, 3)], EditOp::DuplicateLines), ("a\nb\na\nb\nc\n".into(), vec![(4, 7)]));
        assert_eq!(at_carets("aa\n", &[(0, 0), (1, 1)], EditOp::DuplicateLines).1, vec![(3, 3), (4, 4)]);
        assert_eq!(at_carets_of("a\nb\n", &[(0, 3)], EditOp::ToggleComment, Some(c_rules())), ("// a\n// b\n".into(), vec![(0, 9)]));
        assert_eq!(at_carets("c\nb\na\n", &[(0, 3)], EditOp::SortLines), ("b\nc\na\n".into(), vec![(0, 3)]));
        // Nothing selected sorts the file, and leaves the view at its top.
        assert_eq!(at_carets("c\nb\na\n", &[(2, 2)], EditOp::SortLines), ("a\nb\nc\n".into(), vec![(0, 0)]));
        // Nothing above to move past: the carets are left as they were.
        assert_eq!(at_carets("a\nb\nc\nd\n", &[(0, 0), (6, 6)], EditOp::MoveLines { down: false }).1, vec![(0, 0), (4, 4)]);
    }

    /// Neighbouring blocks moved down would otherwise land on top of each
    /// other; they are fused into one block first.
    #[test]
    fn moving_adjacent_lines_down_does_not_lose_one() {
        let (text, _) = at_carets("a\nb\nc\n", &[(0, 0), (2, 2)], EditOp::MoveLines { down: true });
        assert_eq!(text, "c\na\nb\n");
    }

    /// A multi-caret copy joins the selections with newlines; pasting it back
    /// has to hand each caret its own line, not the whole block to all of them.
    #[test]
    fn a_paste_with_one_line_per_caret_is_split_between_them() {
        let (text, _) = at_carets(
            "..\n..\n",
            &[(0, 0), (3, 3)],
            EditOp::Paste("a\nb".into()),
        );
        assert_eq!(text, "a..\nb..\n");
        // A count that does not line up goes in whole at every caret — that is
        // what pasting a block into a column means.
        let (text, _) = at_carets(
            "..\n..\n",
            &[(0, 0), (3, 3)],
            EditOp::Paste("a\nb\nc".into()),
        );
        assert_eq!(text, "a\nb\nc..\na\nb\nc..\n");
        // One caret always takes the whole thing.
        let (text, _) = at_carets("..\n", &[(0, 0)], EditOp::Paste("a\nb".into()));
        assert_eq!(text, "a\nb..\n");
    }

    /// Whole lines, copied with nothing selected, and what each caret selected,
    /// come back as they were taken.
    #[test]
    fn a_copy_of_several_carets_comes_back_one_part_to_each() {
        let back = |parts: &[&str], lines: bool, carets: &[(usize, usize)]| {
            let copied = Copied { parts: parts.iter().map(|part| part.to_string()).collect(), lines };
            at_carets("--\n--\n", carets, EditOp::PasteCopied { copied, indented: false })
        };
        // Whole lines go above, and the carets stay in the lines they were in.
        assert_eq!(back(&["pear\n", "plum\n"], true, &[(1, 1), (4, 4)]), ("pear\n--\nplum\n--\n".into(), vec![(6, 6), (14, 14)]));
        assert_eq!(back(&["pear\n"], true, &[(1, 1), (4, 4)]).0, "pear\n--\npear\n--\n");
        assert_eq!(back(&["pear\n", "plum\n"], true, &[(1, 1)]).0, "pear\nplum\n--\n--\n");
        assert_eq!(back(&["pear\n"], true, &[(0, 2)]).0, "pear\n\n--\n");
        // Selections of several lines, or of whole ones, are parts too.
        assert_eq!(back(&["a\nb", "c\n"], false, &[(0, 0), (3, 3)]).0, "a\nb--\nc\n--\n");
        // Two carets in one line both end up in it.
        assert_eq!(back(&["pear\n"], true, &[(0, 0), (1, 1)]), ("pear\npear\n--\n--\n".into(), vec![(10, 10), (11, 11)]));
        // Counted right, a selection each takes the place of one each.
        assert_eq!(back(&["a\nb", "c"], false, &[(0, 2), (3, 5)]).0, "a\nb\nc\n");
    }

    /// Two parts that hold three lines are still a line for each of three carets.
    #[test]
    fn a_copy_that_has_not_a_part_for_each_caret_is_split_by_its_lines() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        state.apply(Action::Edit { tab, op: EditOp::Insert("-\n-\n-".into()) }, &w);
        state.views.get_mut(&tab).unwrap().set_carets([0, 2, 4].map(Caret::at).to_vec());
        state.apply(Action::Copied(Copied { parts: vec!["a\nb".into(), "c".into()], lines: false }), &w);
        state.apply(Action::Edit { tab, op: EditOp::Paste("a\nb\nc".into()) }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "a-\nb-\nc-");
    }

    #[test]
    fn a_line_copied_with_nothing_selected_is_pasted_above() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        let paste = |state: &mut AppState, text: &str| {
            state.docs.get_mut(doc).unwrap().text = Rope::from_str("salt\n");
            state.apply(Action::PlaceCursor { tab, pos: 2, extend: false }, &w);
            state.apply(Action::Edit { tab, op: EditOp::Paste(text.into()) }, &w);
            state.docs[doc].text.to_string()
        };
        let line = Copied { parts: vec!["\tpear\r\n".into()], lines: true };
        state.apply(Action::Copied(line), &w);
        assert_eq!(paste(&mut state, "\tpear\n"), "\tpear\nsalt\n");
        // Something else on the clipboard since, and it is only text.
        assert_eq!(paste(&mut state, "plum\n"), "saplum\nlt\n");
        // The same text selected by hand goes where the caret is.
        state.apply(Action::Copied(Copied { parts: vec!["\tpear\n".into()], lines: false }), &w);
        assert_eq!(paste(&mut state, "\tpear\n"), "sa\tpear\nlt\n");
    }

    /// Paste And Indent lays the block out for where it lands; an ordinary
    /// paste puts back exactly what was copied.
    ///
    /// The language decides which — `preserveIndent` and `indentOnPaste` in its
    /// own `.tmPreferences` — and C says nothing, which means lay it out. The
    /// numbers are ST's: its `reindent` over a flat block of C gives
    /// 0, 4, 4, 8, 4, 0, and the probe in `tools/sublime-oracle/` is what
    /// measured that rather than a reading of the documentation.
    #[test]
    fn a_paste_is_laid_out_only_when_it_was_asked_to_be() {
        let block = "void f() {\nint x = 1;\nif (x) {\ng();\n}\n}";
        let (text, _) = at_carets_of(
            "\n",
            &[(0, 0)],
            EditOp::PasteIndented(block.into()),
            Some(c_rules()),
        );
        assert_eq!(
            text,
            "void f() {\n    int x = 1;\n    if (x) {\n        g();\n    }\n}\n"
        );
        // The same text through an ordinary paste is the same text.
        let (plain, _) = at_carets_of("\n", &[(0, 0)], EditOp::Paste(block.into()), Some(c_rules()));
        assert_eq!(plain, format!("{block}\n"));
        // Landing inside something already indented: the block is laid out from
        // where the caret is, and the line the caret sits on is left alone —
        // it is where the user put it.
        let (nested, _) = at_carets_of(
            "if (y) {\n    \n}\n",
            &[(13, 13)],
            EditOp::PasteIndented("a();\nif (z) {\nb();\n}".into()),
            Some(c_rules()),
        );
        assert_eq!(nested, "if (y) {\n    a();\n    if (z) {\n        b();\n    }\n}\n");
        // A language that keeps what it is given — a heredoc, a block comment —
        // gets the block moved and not rewritten: the shape it arrived with is
        // the content.
        let mut keeps = c_rules();
        keeps.preserve_indent = true;
        let (kept, _) = at_carets_of(
            "if (y) {\n    \n}\n",
            &[(13, 13)],
            EditOp::PasteIndented("\tvoid f() {\n\t\t\tdeep();\n\t}".into()),
            Some(keeps),
        );
        assert_eq!(
            kept,
            "if (y) {\n    void f() {\n    \t\tdeep();\n    }\n}\n",
            "the block moved to the caret and kept its own shape"
        );
        // And a document with no rules at all pastes what it was handed.
        let (bare, _) = at_carets(" \n", &[(0, 0)], EditOp::PasteIndented(block.into()));
        assert_eq!(bare, format!("{block} \n"));
    }

    /// Tab means two different things at once when the carets disagree: a
    /// multi-line selection shifts its lines, a bare caret types a tab stop.
    /// Deciding per operation instead of per caret fused the bare carets into
    /// a selection nobody made.
    #[test]
    fn indent_is_line_scoped_per_caret_not_per_operation() {
        // Two bare carets on one line each get their own tab stop, even with
        // a multi-line selection elsewhere in the view.
        // The second caret tabs to the next stop from where it now sits, which
        // is three columns on, not four.
        let (text, _) = at_carets("ab\ncd\nef\n", &[(0, 0), (1, 1), (3, 8)], EditOp::Indent);
        assert_eq!(text, "    a   b\n    cd\n    ef\n");
        // On its own, a bare caret still types rather than indenting.
        let (text, _) = at_carets("ab\n", &[(1, 1)], EditOp::Indent);
        assert_eq!(text, "a   b\n");
    }

    /// Tab over a block shifts it and leaves it selected, so the next Tab
    /// shifts the same block again and shift+Tab takes the level back.
    #[test]
    fn indenting_a_block_keeps_it_selected() {
        let (text, carets) = at_carets("ab\ncd\nef\n", &[(0, 8)], EditOp::Indent);
        assert_eq!(text, "    ab\n    cd\n    ef\n");
        // Still the same lines: the start of a line stays at the start of it,
        // and the end moved by what went in above it.
        assert_eq!(carets, [(0, 20)]);
        let (text, carets) = at_carets("    ab\n    cd\n    ef\n", &[(0, 20)], EditOp::Outdent);
        assert_eq!(text, "ab\ncd\nef\n");
        assert_eq!(carets, [(0, 8)]);
        // A selection inside one line is a block too, for outdent: it keeps
        // its columns, less what came off the front.
        let (text, carets) = at_carets("    abcd\n", &[(6, 8)], EditOp::Outdent);
        assert_eq!(text, "abcd\n");
        assert_eq!(carets, [(2, 4)]);
    }

    /// Recasing rewrites text in place, so the selections have to survive it —
    /// otherwise one Title Case leaves nothing to press lowercase on.
    #[test]
    fn recasing_keeps_every_selection() {
        let (text, carets) = at_carets("aa bb cc", &[(0, 2), (3, 5)], EditOp::Case(Case::Upper));
        assert_eq!(text, "AA BB cc");
        assert_eq!(carets, [(0, 2), (3, 5)]);
    }

    /// Every caret encodes its own selection, and what each one wrote stays
    /// selected — so the decode that takes it back has something to act on.
    #[test]
    fn transforming_acts_at_every_caret() {
        let (text, carets) =
            at_carets("foo bar", &[(0, 3), (4, 7)], EditOp::Transform(Transform::Base64Encode));
        assert_eq!(text, "Zm9v YmFy");
        assert_eq!(carets, [(0, 4), (5, 9)]);
        // With no selection it is the word under the caret, as recasing is.
        let (text, _) = at_carets("a b", &[(0, 0)], EditOp::Transform(Transform::HexEncode));
        assert_eq!(text, "61 b");
        // Text that is not that encoding is left alone rather than mangled:
        // nothing at all to apply is `None`, which is no edit and no undo step.
        let mut doc = Document::new(None, Rope::from_str("not base64!"));
        let carets = [Caret { anchor: 0, cursor: 11, goal_col: None, primary: true }];
        let op = EditOp::Transform(Transform::Base64Decode);
        let prefs = test_prefs(&doc, crate::user::settings::AutoEdits::ALL, doc.syntax_rules.as_deref().cloned());
        assert!(
            apply_at_carets(
                &mut doc,
                &fold::Folds::default(),
                &carets,
                &op,
                &prefs
            )
            .is_none()
        );
        assert_eq!(doc.text.to_string(), "not base64!");
    }

    /// A position inside text an edit removed has nowhere of its own to be, so
    /// it collapses to where that text began.
    #[test]
    fn positions_map_through_the_edits_that_moved_them() {
        let edits = vec![
            Edit { start: 0, removed: String::new(), inserted: "xy".into() },
            Edit { start: 6, removed: "abc".into(), inserted: "-".into() },
        ];
        // Text inserted exactly at the position does not push it along.
        assert_eq!(document::map_position(0, &edits), 0);
        // After the insertion, before the replacement: shifted by two.
        assert_eq!(document::map_position(3, &edits), 5);
        // Inside the removed run: back to where that run started.
        assert_eq!(document::map_position(5, &edits), 6);
        // Past both: shifted by the net of the two.
        assert_eq!(document::map_position(10, &edits), 10);
    }

    #[test]
    fn duplicate_lines() {
        assert_eq!(
            apply("a\nb\nc\n", 2..2, EditOp::DuplicateLines).unwrap(),
            "a\nb\nb\nc\n"
        );
        // The last line has no terminator; the copy has to bring one.
        assert_eq!(
            apply("a\nb", 2..2, EditOp::DuplicateLines).unwrap(),
            "a\nb\nb"
        );
        // A selection duplicates every line it touches.
        assert_eq!(
            apply("a\nb\nc\n", 0..3, EditOp::DuplicateLines).unwrap(),
            "a\nb\na\nb\nc\n"
        );
    }

    #[test]
    fn delete_lines() {
        assert_eq!(apply("a\nb\nc\n", 2..2, EditOp::DeleteLines).unwrap(), "a\nc\n");
        assert_eq!(apply("a\nb\nc\n", 0..3, EditOp::DeleteLines).unwrap(), "c\n");
        // Deleting the final line takes the newline before it, not after.
        assert_eq!(apply("a\nb", 2..2, EditOp::DeleteLines).unwrap(), "a");
        assert_eq!(apply("only", 0..0, EditOp::DeleteLines).unwrap(), "");
    }

    /// F9: the selected lines sorted, with the repeats gone — and with
    /// nothing selected, the file.
    /// Any of the identifier cases converts into any of the others, whichever
    /// one the text was written in.
    #[test]
    fn identifiers_recase_between_every_shape() {
        let all = |text: &str| {
            (
                recase(text, Case::Camel),
                recase(text, Case::Snake),
                recase(text, Case::Kebab),
            )
        };
        for source in ["fooBarBaz", "foo_bar_baz", "foo-bar-baz", "Foo Bar Baz"] {
            assert_eq!(
                all(source),
                ("fooBarBaz".into(), "foo_bar_baz".into(), "foo-bar-baz".into()),
                "from {source}"
            );
        }
        // A run of capitals is one word up to the last of them.
        assert_eq!(recase("HTTPServer", Case::Snake), "http_server");
        // Digits start a word of their own.
        assert_eq!(recase("utf8Text", Case::Kebab), "utf-8-text");
        // The indentation is not part of the identifier.
        assert_eq!(recase("    fooBar", Case::Snake), "    foo_bar");
        // A selection over several lines is several identifiers.
        assert_eq!(recase("fooBar\nbazQux", Case::Snake), "foo_bar\nbaz_qux");
    }

    /// Indentation is the file's own answer: converting it rewrites every
    /// line's leading whitespace and nothing else, whichever mix of tabs and
    /// spaces was there.
    #[test]
    fn indentation_converts_both_ways() {
        assert_eq!(
            apply("a\n    b\n        c\n", 0..0, EditOp::ConvertIndent { tabs: true }).unwrap(),
            "a\n\tb\n\t\tc\n"
        );
        assert_eq!(
            apply("a\n\tb\n\t\tc\n", 0..0, EditOp::ConvertIndent { tabs: false }).unwrap(),
            "a\n    b\n        c\n"
        );
        // A tab counts as the columns it covers, not as one character.
        assert_eq!(
            apply("\t  x\n", 0..0, EditOp::ConvertIndent { tabs: false }).unwrap(),
            "      x\n"
        );
        // Text that is already written that way is not rewritten.
        assert!(apply("    a\n", 0..0, EditOp::ConvertIndent { tabs: false }).is_none());
    }

    #[test]
    fn sorting_lines_sorts_and_uniques() {
        assert_eq!(
            apply("b\na\nb\nc\n", 0..8, EditOp::SortLines).unwrap(),
            "a\nb\nc\n"
        );
        // Nothing selected is the whole document, caret or no caret.
        assert_eq!(
            apply("b\na\nb\n", 2..2, EditOp::SortLines).unwrap(),
            "a\nb\n"
        );
        // A file that ends without a terminator still does.
        assert_eq!(apply("b\na", 0..0, EditOp::SortLines).unwrap(), "a\nb");
        // Already sorted and already unique is nothing to do.
        assert!(apply("a\nb\n", 0..0, EditOp::SortLines).is_none());
        // One line is nothing to sort.
        assert!(apply("only\n", 0..0, EditOp::SortLines).is_none());
    }

    #[test]
    fn move_lines() {
        let up = EditOp::MoveLines { down: false };
        let down = EditOp::MoveLines { down: true };
        assert_eq!(apply("a\nb\nc\n", 2..2, up).unwrap(), "b\na\nc\n");
        assert_eq!(apply("a\nb\nc\n", 0..0, down).unwrap(), "b\na\nc\n");
        // At the edges there is nothing to swap with.
        assert!(apply("a\nb\n", 0..0, EditOp::MoveLines { down: false }).is_none());
        assert!(apply("a\nb", 2..2, EditOp::MoveLines { down: true }).is_none());
        // Moving into a last line that has no terminator keeps it that way.
        assert_eq!(
            apply("a\nb", 0..0, EditOp::MoveLines { down: true }).unwrap(),
            "b\na"
        );
        assert_eq!(
            apply("a\nb", 2..2, EditOp::MoveLines { down: false }).unwrap(),
            "b\na"
        );
        // CRLF survives the swap.
        assert_eq!(
            apply("a\r\nb\r\n", 3..3, EditOp::MoveLines { down: false }).unwrap(),
            "b\r\na\r\n"
        );
    }

    /// A selection becomes one caret per line it covers, at the end of each —
    /// and it is per caret, so two selections give the lines of both.
    #[test]
    fn a_selection_splits_into_a_caret_on_every_line() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded {
                path: crate::disk::real(crate::testing::temp_root()).unwrap().join("split-lines.rs"),
                text: "one\ntwo\nthree\nfour\n".into(),
                disk: None,
            },
            &w,
        );
        let tab = state.win().tabs[0].id;
        // From the middle of "one" to the middle of "three".
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret {
            anchor: 1,
            cursor: 10,
            goal_col: None,
            primary: true,
        }]);
        state.apply(Action::SplitIntoLines { tab }, &w);
        let ends: Vec<usize> = state.views[&tab].carets().iter().map(|c| c.cursor).collect();
        // End of "one", end of "two", and where the selection stopped.
        assert_eq!(ends, [3, 7, 10]);
        assert!(
            state.views[&tab].carets().iter().all(|c| !c.has_selection()),
            "the selection is spent on making the carets"
        );
    }

    /// A line moved past one that reads the same still moves. The swap has no
    /// text to splice — the two lines are identical — and the caret used to
    /// stop dead there: every further press asked for the same no-op, so it
    /// could not be walked out of a run of blank or repeated lines.
    #[test]
    fn a_line_moved_past_its_twin_still_moves() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let path = crate::disk::real(crate::testing::temp_root())
            .unwrap()
            .join("move-lines-twins.rs");
        state.apply(
            Action::FileLoaded {
                path,
                text: "a\nx\nx\nx\nb\n".into(),
                disk: None,
            },
            &w,
        );
        let tab = state.win().tabs[0].id;
        // On the last of the three identical lines.
        let at = state.docs[state.views[&tab].doc].text.line_to_char(3);
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret {
            anchor: at,
            cursor: at,
            goal_col: None,
            primary: true,
        }]);

        let line_of = |state: &AppState, tab: TabId| {
            let view = &state.views[&tab];
            state.docs[view.doc].text.char_to_line(view.cursor())
        };
        for expected in [2, 1, 0] {
            state.apply(
                Action::Edit {
                    tab,
                    op: EditOp::MoveLines { down: false },
                },
                &w,
            );
            assert_eq!(line_of(&state, tab), expected, "the caret kept going up");
        }
        // The text is what it was until the line actually passes a different
        // one, and then it is the swap and nothing else.
        assert_eq!(state.docs[state.views[&tab].doc].text.to_string(), "x\na\nx\nx\nb\n");
    }

    /// The rule the editor is built on: a path has one buffer, however many
    /// views are looking at it. Opening it again finds the tab it is already
    /// in; cloning gives a second view, never a second rope; and an edit made
    /// through either is the same edit, because there is only one document to
    /// make it to.
    #[test]
    fn one_file_is_one_buffer_however_many_views_it_has() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let path = crate::disk::real(crate::testing::temp_root())
            .unwrap()
            .join("one-buffer-test.rs");

        let loaded = |text: &str| Action::FileLoaded {
            path: path.clone(),
            text: text.into(),
            disk: None,
        };
        state.apply(loaded("fn main() {}\n"), &w);
        assert_eq!(state.docs.len(), 1);
        assert_eq!(state.win().tabs.len(), 1);

        // A read that raced another way in does not become a second buffer.
        state.apply(loaded("something else\n"), &w);
        assert_eq!(state.docs.len(), 1);
        assert_eq!(state.win().tabs.len(), 1);

        // Neither does opening it again: that is the tab it is already in.
        state.apply(Action::OpenPath(path.clone()), &w);
        assert_eq!(state.docs.len(), 1);
        assert_eq!(state.win().tabs.len(), 1);

        // A clone is a second view onto the one rope.
        state.apply(Action::CloneTab(0), &w);
        assert_eq!(state.win().tabs.len(), 2);
        assert_eq!(state.docs.len(), 1);
        let first = state.win().tabs[0].id;
        let second = state.win().tabs[1].id;
        assert_eq!(state.views[&first].doc, state.views[&second].doc);

        // So an edit through one is the text of the other, and the two keep
        // their own carets doing it.
        state.apply(
            Action::Edit {
                tab: first,
                op: EditOp::Insert("x".into()),
            },
            &w,
        );
        let doc = state.views[&first].doc;
        assert!(state.docs[doc].text.to_string().starts_with('x'));
        assert_ne!(state.views[&first].cursor(), state.views[&second].cursor());

        // And closing one view leaves the file open in the other.
        state.apply(Action::CloseTab(1), &w);
        assert_eq!(state.docs.len(), 1);
        assert_eq!(state.doc_by_path(&path), Some(doc));
    }

    /// The line ending is read off the file rather than assumed, a newline
    /// typed into a CRLF file is a CRLF, and choosing one from the status bar
    /// rewrites the rest as one undoable change.
    #[test]
    fn a_file_keeps_the_line_endings_it_arrived_with_until_told_otherwise() {
        use crate::state::document::LineEnding;
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;

        // As if read off disk.
        {
            let d = state.docs.get_mut(doc).unwrap();
            d.text = Rope::from_str("one\r\ntwo\r\n");
            d.line_ending = LineEnding::detect(&d.text).unwrap_or_default();
        }
        assert_eq!(state.docs.get(doc).unwrap().line_ending, LineEnding::Crlf);

        // A newline typed into it is the file's own terminator, not "\n".
        let at = 3;
        state
            .views
            .get_mut(&tab)
            .unwrap()
            .set_carets(vec![Caret { anchor: at, cursor: at, goal_col: None, primary: true }]);
        state.apply(Action::Edit { tab, op: EditOp::Newline }, &w);
        assert_eq!(
            state.docs.get(doc).unwrap().text.to_string(),
            "one\r\n\r\ntwo\r\n"
        );

        // And converting rewrites every one of them, as one undo.
        let undos = state.docs.get(doc).unwrap().history.steps().len();
        state.apply(
            Action::SetLineEnding { view: tab, ending: LineEnding::Lf },
            &w,
        );
        assert_eq!(state.docs.get(doc).unwrap().text.to_string(), "one\n\ntwo\n");
        assert_eq!(state.docs.get(doc).unwrap().history.steps().len(), undos + 1);

        state.apply(Action::Undo { tab }, &w);
        assert_eq!(
            state.docs.get(doc).unwrap().text.to_string(),
            "one\r\n\r\ntwo\r\n"
        );

        // Converting a file that already ends its lines that way changes
        // nothing, and does not dirty it with a transaction that does nothing.
        let undos = state.docs.get(doc).unwrap().history.steps().len();
        state.apply(
            Action::SetLineEnding { view: tab, ending: LineEnding::Crlf },
            &w,
        );
        assert_eq!(state.docs.get(doc).unwrap().history.steps().len(), undos);
    }

    /// Typing the `>` that finishes an opening tag writes the closing one and
    /// leaves the caret between them — at every caret, and only where what is
    /// there really is an opening tag.
    #[test]
    fn typing_the_end_of_a_tag_closes_it() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.settings_mut().auto_close_tags = true;
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;

        let typed = |state: &mut AppState, text: &str| {
            for c in text.chars() {
                state.apply(
                    Action::Edit { tab, op: EditOp::Insert(c.to_string()) },
                    &w,
                );
            }
        };
        typed(&mut state, "<div class=\"a\">");
        assert_eq!(
            state.docs.get(doc).unwrap().text.to_string(),
            "<div class=\"a\"></div>"
        );
        // Between the two, which is where the next thing goes.
        assert_eq!(state.view(tab).unwrap().cursor(), 15);
        // So typing on carries on inside it.
        typed(&mut state, "hi");
        assert_eq!(
            state.docs.get(doc).unwrap().text.to_string(),
            "<div class=\"a\">hi</div>"
        );
    }

    /// The things that are not an opening tag, and are left alone: a closing
    /// tag, a comment, a self-closing tag, a void element, a `>` inside a
    /// quoted attribute — and everything when the setting is off.
    #[test]
    fn what_is_not_an_opening_tag_is_not_closed() {
        let text = Rope::from_str("");
        let _ = text;
        let at_end = |line: &str| {
            let rope = Rope::from_str(line);
            open_tag_before(&rope, rope.len_chars())
        };

        assert_eq!(at_end("<div"), Some("div".into()));
        assert_eq!(at_end("<my-component v-if=\"x\""), Some("my-component".into()));
        assert_eq!(at_end("  <Foo bar={baz}"), Some("Foo".into()));

        assert_eq!(at_end("</div"), None, "a closing tag");
        assert_eq!(at_end("<!-- note"), None, "a comment");
        assert_eq!(at_end("<?php"), None, "a processing instruction");
        assert_eq!(at_end("<br/"), None, "already self-closing");
        assert_eq!(at_end("<br"), None, "a void element");
        assert_eq!(at_end("<input type=\"text\""), None, "also a void element");
        assert_eq!(at_end("<a href=\"x>y"), None, "inside a quoted value");
        assert_eq!(at_end("<div>text"), None, "the tag already closed");
        assert_eq!(at_end("plain text"), None, "no tag at all");

        // Off is off.
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.settings_mut().auto_close_tags = false;
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        for c in "<div>".chars() {
            state.apply(
                Action::Edit { tab, op: EditOp::Insert(c.to_string()) },
                &w,
            );
        }
        assert_eq!(state.docs.get(doc).unwrap().text.to_string(), "<div>");
    }

    /// Typing the `/` of a `</` asks which tag is still open and writes the
    /// rest of the answer, leaving the caret past it.
    #[test]
    fn typing_a_closing_tag_finishes_it() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.settings_mut().auto_close_tags = true;
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        let text = |state: &AppState| state.docs.get(doc).unwrap().text.to_string();
        let set = |state: &mut AppState, at: usize| {
            state.views.get_mut(&tab).unwrap().set_carets(vec![Caret {
                anchor: at,
                cursor: at,
                goal_col: None,
                primary: true,
            }]);
        };

        state.apply(Action::Edit { tab, op: EditOp::Paste("<ul><li>one".into()) }, &w);
        set(&mut state, 11);
        for c in "</".chars() {
            state.apply(Action::Edit { tab, op: EditOp::Insert(c.to_string()) }, &w);
        }
        assert_eq!(text(&state), "<ul><li>one</li>");
        assert_eq!(state.view(tab).unwrap().cursor(), 16);

        // And again: the `<li>` is spent, so the next one asks about the list.
        for c in "</".chars() {
            state.apply(Action::Edit { tab, op: EditOp::Insert(c.to_string()) }, &w);
        }
        assert_eq!(text(&state), "<ul><li>one</li></ul>");

        // Nothing open, nothing written — the `/` is just a `/`.
        state.apply(Action::Edit { tab, op: EditOp::Insert("</".into()) }, &w);
        assert_eq!(text(&state), "<ul><li>one</li></ul></");
    }

    /// Close Tag writes the same answer from wherever the caret has got to,
    /// at every caret, and says nothing where nothing is open.
    #[test]
    fn close_tag_closes_what_is_still_open() {
        let at_end = |text: &str| {
            let rope = Rope::from_str(text);
            unclosed_tag_before(&rope, rope.len_chars(), 20_000, &|_| None)
        };

        assert_eq!(at_end("<div>"), Some("div".into()));
        assert_eq!(at_end("<ul><li>one"), Some("li".into()));
        assert_eq!(at_end("<ul><li>one</li>"), Some("ul".into()));
        assert_eq!(at_end("<ul><li>one</li></ul>"), None, "all of it closed");
        assert_eq!(at_end("<br><div>x"), Some("div".into()), "a void element");
        assert_eq!(at_end("<div><img/>x"), Some("div".into()), "self-closing");
        assert_eq!(at_end("plain text"), None);
        // The tag being typed is not a tag that has been passed.
        assert_eq!(at_end("<div><span"), Some("div".into()));
        // And a search that would have to read further than it may finds
        // nothing rather than paying for it.
        assert_eq!(unclosed_tag_before(&Rope::from_str("<div>xxxxxxxxxx"), 15, 4, &|_| None), None);

        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        state.apply(Action::Edit { tab, op: EditOp::Paste("<a>x\n<b>y\nplain".into()) }, &w);
        // One caret at the end of each line: two answers and one silence.
        state.views.get_mut(&tab).unwrap().set_carets(vec![
            Caret { anchor: 4, cursor: 4, goal_col: None, primary: true },
            Caret { anchor: 9, cursor: 9, goal_col: None, primary: false },
            Caret { anchor: 15, cursor: 15, goal_col: None, primary: false },
        ]);
        state.apply(Action::Edit { tab, op: EditOp::CloseTag }, &w);
        assert_eq!(
            state.docs.get(doc).unwrap().text.to_string(),
            "<a>x</a>\n<b>y</b>\nplain"
        );
    }

    /// A caret in a tag name finds the name that answers it — forwards from an
    /// opening tag, backwards from a closing one, through the nesting, and
    /// nowhere else.
    #[test]
    fn a_caret_in_a_tag_name_finds_its_partner() {
        let text = Rope::from_str("<ul>\n  <li>a</li>\n</ul>\n");
        let pair = |at: usize| tag_pair(&text, at, 20_000, &|_| None);

        // In `ul`, either end of the name.
        assert_eq!(pair(2), Some(((1, 3), (20, 22))));
        assert_eq!(pair(3), Some(((1, 3), (20, 22))));
        // And from the closing one, the same pair the other way round.
        assert_eq!(pair(21), Some(((20, 22), (1, 3))));
        // The inner one is its own pair, not the outer one's.
        assert_eq!(pair(9), Some(((8, 10), (14, 16))));

        // Not in a name: in the text, on the `<`, out among the attributes.
        assert_eq!(pair(11), None, "in the text");
        assert_eq!(pair(0), None, "before the `<`");
        assert_eq!(
            tag_pair(&Rope::from_str("<div class=\"a\">x</div>"), 8, 20_000, &|_| None),
            None,
            "in an attribute"
        );
        // A tag that answers itself has no partner to point at.
        assert_eq!(tag_pair(&Rope::from_str("<br/>"), 2, 20_000, &|_| None), None);
        assert_eq!(tag_pair(&Rope::from_str("<img src=\"x\">"), 2, 20_000, &|_| None), None);
        // Unclosed is unmarked, and so is a partner further away than the
        // search may read.
        assert_eq!(tag_pair(&Rope::from_str("<div>x"), 2, 20_000, &|_| None), None);
        assert_eq!(tag_pair(&text, 2, 4, &|_| None), None);

        // One in a comment answers nothing outside it, from either side.
        let commented = Rope::from_str("<b>x<!-- </b> <b> -->y</b>");
        let place = |at: usize| Some(if (4..21).contains(&at) { brackets::Place::Text } else { brackets::Place::Code });
        assert_eq!(tag_pair(&commented, 1, 20_000, &place), Some(((1, 2), (24, 25))));
        assert_eq!(tag_pair(&commented, 24, 20_000, &place), Some(((24, 25), (1, 2))));
        assert_eq!(tag_pair(&commented, 11, 20_000, &place), None);

        // A pair inside a string is still a pair: this reads text, not syntax.
        let jsx = Rope::from_str("const s = \"<b>hi</b>\";");
        assert_eq!(tag_pair(&jsx, 12, 20_000, &|_| None), Some(((12, 13), (18, 19))));
    }

    /// Swap Quotes turns every quoted run on the lines the carets touch the
    /// other way round, and pressing it again brings the line back.
    #[test]
    fn swapping_quotes_swaps_the_runs_and_comes_back() {
        assert_eq!(swapped_quotes("let a = \"x\";").unwrap(), "let a = 'x';");
        assert_eq!(swapped_quotes("let a = 'x';").unwrap(), "let a = \"x\";");
        // Two runs on a line are two runs.
        assert_eq!(swapped_quotes("f(\"a\", \"b\")").unwrap(), "f('a', 'b')");
        // What is inside says the same thing afterwards: an escape that is no
        // longer needed goes, and a quote that now needs one gets it.
        assert_eq!(swapped_quotes("\"say \\\"hi\\\"\"").unwrap(), "'say \"hi\"'");
        assert_eq!(swapped_quotes("\"it's\"").unwrap(), "'it\\'s'");
        assert_eq!(swapped_quotes("'it\\'s'").unwrap(), "\"it's\"");
        // A quote with no partner on its line is left where it is, and a line
        // with nothing to swap is not an edit at all.
        assert_eq!(swapped_quotes("don't"), None);
        assert_eq!(swapped_quotes("plain text"), None);
        assert_eq!(swapped_quotes("\\\"escaped"), None);

        // Line-scoped and multi-caret: one caret per line, both lines swapped,
        // and the third line untouched because nothing is on it to swap.
        let (text, _) = at_carets(
            "a = \"one\"\nb = 'two'\nplain\n",
            &[(2, 2), (12, 12), (22, 22)],
            EditOp::SwapQuotes,
        );
        assert_eq!(text, "a = 'one'\nb = \"two\"\nplain\n");

        // A selection spanning lines does all of them, once each.
        let (text, _) = at_carets("a = \"1\"\nb = \"2\"\n", &[(0, 12)], EditOp::SwapQuotes);
        assert_eq!(text, "a = '1'\nb = '2'\n");
    }

    /// A moved file is the same buffer somewhere else: the rope, the undo
    /// history and the carets all stay, the path changes, and the next save
    /// goes to the new place rather than writing the old file back into
    /// existence.
    #[test]
    fn a_renamed_file_takes_its_buffer_with_it() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let old = PathBuf::from("/p/src/old.txt");
        let doc = state
            .docs
            .insert(Document::new(Some(old.clone()), Rope::from_str("body\n")));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("edited ".into()) }, &w);
        let undos = state.docs.get(doc).unwrap().history.steps().len();

        let new = PathBuf::from("/p/src/new.rs");
        state.apply(
            Action::PathMoved { from: old.clone(), to: new.clone() },
            &w,
        );

        // Same document, not a second one.
        assert_eq!(state.docs.len(), 1);
        assert_eq!(state.doc_by_path(&new), Some(doc));
        assert_eq!(state.doc_by_path(&old), None);
        // Everything in it survived the move.
        assert_eq!(state.docs.get(doc).unwrap().text.to_string(), "edited body\n");
        assert_eq!(state.docs.get(doc).unwrap().history.steps().len(), undos);
        assert!(state.docs.get(doc).unwrap().is_dirty(), "still unsaved work");
        // And the name decides the language again.
        assert_eq!(state.docs.get(doc).unwrap().language, Language::Rust);
        // The tab is still the tab, showing the new name.
        assert_eq!(state.win().tabs.len(), 1);
        assert_eq!(state.docs.get(doc).unwrap().title(), "new.rs");
    }

    /// Two tabs saying `index.js` say where they are instead. Each says as
    /// much of the folder above it as it takes to be told from the others, and
    /// no more — the sidebar's rule for roots, on the bar.
    #[test]
    fn tabs_that_share_a_name_say_where_they_are() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let open = |state: &mut AppState, path: &str| {
            state.apply(
                Action::FileLoaded {
                    path: PathBuf::from(path),
                    text: "x\n".into(),
                    disk: None,
                },
                &w,
            );
        };

        open(&mut state, "/p/src/index.js");
        assert_eq!(state.tab_label(Path::new("/p/src/index.js")), "index.js");

        // The second one arrives, and both names grow by exactly one folder.
        open(&mut state, "/p/something/index.js");
        assert_eq!(state.tab_label(Path::new("/p/src/index.js")), "src/index.js");
        assert_eq!(
            state.tab_label(Path::new("/p/something/index.js")),
            "something/index.js"
        );

        // A name nobody shares is left as short as it can be.
        open(&mut state, "/p/main.rs");
        assert_eq!(state.tab_label(Path::new("/p/main.rs")), "main.rs");

        // A third whose *parent* is called `src` too keeps going until it is
        // its own, and takes only the one it collides with along.
        open(&mut state, "/other/src/index.js");
        assert_eq!(
            state.tab_label(Path::new("/p/src/index.js")),
            "p/src/index.js"
        );
        assert_eq!(
            state.tab_label(Path::new("/other/src/index.js")),
            "other/src/index.js"
        );
        assert_eq!(
            state.tab_label(Path::new("/p/something/index.js")),
            "something/index.js"
        );

        // And what a tab is actually painted with is that name.
        let title = |state: &AppState, path: &str| {
            let tab = state
                .win()
                .tabs
                .iter()
                .find(|tab| {
                    state.doc_of(tab.id).and_then(|d| d.path.as_deref()) == Some(Path::new(path))
                })
                .expect("no tab for that path");
            tab.content.title(&crate::ui::Ctx {
                state,
                tab: Some(tab.id),
                is_active_tab: false,
            })
        };
        assert_eq!(title(&state, "/p/src/index.js"), "p/src/index.js");
        assert_eq!(title(&state, "/p/main.rs"), "main.rs");

        // And it is worked out where the files open here change, not per tab
        // per frame: after a sync every tab's name is in the window, the same
        // name working it out from scratch gives, and syncing again with
        // nothing moved leaves it exactly as it was.
        state.sync_tab_labels();
        let from = state.win().labels_from;
        assert_ne!(from, 0, "the paths open here say what the names were made of");
        for path in ["/p/src/index.js", "/other/src/index.js", "/p/main.rs"] {
            let path = PathBuf::from(path);
            let win = state.win();
            assert_eq!(
                win.labels.get(&path),
                Some(&state.tab_label_now(win, &path)),
                "{}",
                path.display()
            );
        }
        state.sync_tab_labels();
        assert_eq!(state.win().labels_from, from, "nothing opened, nothing worked out");

        // A file arriving is: `main.rs` has company now and both say where
        // they are, on the frame it opens.
        open(&mut state, "/other/main.rs");
        state.sync_tab_labels();
        assert_ne!(state.win().labels_from, from, "the files open here moved");
        assert_eq!(state.tab_label(Path::new("/p/main.rs")), "p/main.rs");
        assert_eq!(state.tab_label(Path::new("/other/main.rs")), "other/main.rs");
    }

    /// The branch is a fact about the folder a file is in: asked once however
    /// many files in it are open, answered for all of them, and asked again
    /// when one of them moves somewhere else.
    #[test]
    fn the_branch_is_asked_once_per_folder_and_answers_every_file_in_it() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        for name in ["a.rs", "b.rs"] {
            state.apply(
                Action::FileLoaded {
                    path: PathBuf::from(format!("/p/src/{name}")),
                    text: "x\n".into(),
                    disk: None,
                },
                &w,
            );
        }
        assert_eq!(
            state.git_asks.len(),
            1,
            "two files in one folder is one question"
        );

        state.apply(
            Action::GitBranch {
                dir: PathBuf::from("/p/src"),
                branch: Some("master".into()),
            },
            &w,
        );
        assert!(state.git_asks.is_empty());
        for doc in state.docs.values() {
            assert_eq!(doc.git_branch.as_deref(), Some("master"));
        }

        // Moved into somewhere else: what was true of where it was is not a
        // fact about where it is, so it says nothing until the answer lands.
        state.apply(
            Action::PathMoved {
                from: PathBuf::from("/p/src/a.rs"),
                to: PathBuf::from("/other/a.rs"),
            },
            &w,
        );
        let moved = state.doc_by_path(Path::new("/other/a.rs")).unwrap();
        assert_eq!(state.docs[moved].git_branch, None);
        assert!(state.git_asks.contains(Path::new("/other")));
        // The file that did not move is not touched.
        let stayed = state.doc_by_path(Path::new("/p/src/b.rs")).unwrap();
        assert_eq!(state.docs[stayed].git_branch.as_deref(), Some("master"));
    }

    /// A file that was closed still follows its rename.
    ///
    /// The reopen stack is filed under a path and holds no buffer, so it is
    /// the one thing here that is about files precisely *because* they are not
    /// open — which is why it cannot be retargeted alongside the open
    /// documents, and for a long time was: the loop that did it ran over
    /// `moved`, built from `docs`, so it compared closed files against the old
    /// paths of open ones and matched nothing. Ctrl+Shift+T then read a file
    /// at the name it had left.
    #[test]
    fn what_was_closed_follows_the_rename_too() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let closed = |path: &str| crate::user::session::ClosedSession {
            path: Some(PathBuf::from(path)),
            git: None,
            view: Default::default(),
            at: 0,
        };
        state.win_mut().closed.push(closed("/p/a.rs"));
        state.win_mut().closed.push(closed("/p/deep/b.rs"));
        state.win_mut().closed.push(closed("/elsewhere/c.rs"));

        // Nothing under it is open, which is the case the whole entry is about
        // and the one that used to be skipped by an early return.
        assert!(state.docs.is_empty());
        state.apply(
            Action::PathMoved { from: PathBuf::from("/p"), to: PathBuf::from("/q") },
            &w,
        );
        let paths: Vec<_> = state.win().closed.iter().map(|c| c.path.clone()).collect();
        assert_eq!(
            paths,
            [
                Some(PathBuf::from("/q/a.rs")),
                Some(PathBuf::from("/q/deep/b.rs")),
                Some(PathBuf::from("/elsewhere/c.rs")),
            ],
            "everything under it, and nothing that was not"
        );

        // A file renamed on its own, in a second window: every window's stack,
        // because a file that moved is still that file wherever it was shut.
        let second = state.open_window();
        state.windows.iter_mut().find(|win| win.id == second).unwrap().closed.push(closed("/q/a.rs"));
        state.apply(
            Action::PathMoved { from: PathBuf::from("/q/a.rs"), to: PathBuf::from("/q/z.rs") },
            &w,
        );
        for win in state.windows.iter() {
            assert!(
                win.closed.iter().all(|c| c.path.as_deref() != Some(Path::new("/q/a.rs"))),
                "a stale name left on a stack somebody can press Ctrl+Shift+T on"
            );
        }
    }

    /// Renaming a folder retargets everything under it — buffers, the roots the
    /// sidebar shows, and the folders it has expanded. A tab left pointing
    /// inside a directory that no longer exists is a save that recreates it.
    #[test]
    fn renaming_a_folder_carries_everything_under_it() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.win_mut().tree.add_root(PathBuf::from("/p"), true);
        state.win_mut().tree.add_root(PathBuf::from("/p"), true);

        state.win_mut().tree.expand(&crate::state::filetree::Place::root(PathBuf::from("/p").clone()));
        for dir in ["/p/src", "/p/src/deep"] {
            state.win_mut().tree.expand(&Place::new("/p", dir));
        }
        state
            .win_mut()
            .tree
            .set_selection(vec![Place::new("/p", "/p/src/deep/a.rs")]);

        let a = state.docs.insert(Document::new(
            Some(PathBuf::from("/p/src/deep/a.rs")),
            Rope::from_str("a\n"),
        ));
        let outside = state.docs.insert(Document::new(
            Some(PathBuf::from("/p/other/b.rs")),
            Rope::from_str("b\n"),
        ));
        state.open_doc_tab(a);
        state.open_doc_tab(outside);

        state.apply(
            Action::PathMoved {
                from: PathBuf::from("/p/src"),
                to: PathBuf::from("/p/lib"),
            },
            &w,
        );

        assert_eq!(
            state.docs.get(a).unwrap().path.as_deref(),
            Some(Path::new("/p/lib/deep/a.rs"))
        );
        // A file that was not under it is not touched.
        assert_eq!(
            state.docs.get(outside).unwrap().path.as_deref(),
            Some(Path::new("/p/other/b.rs"))
        );
        // The sidebar followed too, so the folder does not fold itself up.
        let tree = &state.win().tree;
        assert!(tree.is_expanded(Path::new("/p"), Path::new("/p/lib")));
        assert!(tree.is_expanded(Path::new("/p"), Path::new("/p/lib/deep")));
        assert!(!tree.is_expanded(Path::new("/p"), Path::new("/p/src")));
        assert_eq!(tree.selection(), [Place::new("/p", "/p/lib/deep/a.rs")]);
    }

    /// Save As moves the buffer rather than opening a second one, and writing
    /// over a file that is already open makes the two into one.
    #[test]
    fn save_as_moves_the_buffer_and_never_leaves_two_of_them() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();

        let one = PathBuf::from("/p/one.txt");
        let two = PathBuf::from("/p/two.txt");
        let a = state
            .docs
            .insert(Document::new(Some(one.clone()), Rope::from_str("first\n")));
        let b = state
            .docs
            .insert(Document::new(Some(two.clone()), Rope::from_str("second\n")));
        state.open_doc_tab(a);
        let first = state.active_tab_id().unwrap();
        state.open_doc_tab(b);
        let second = state.active_tab_id().unwrap();
        assert_eq!(state.win().tabs.len(), 2);
        // The view that is about to be moved onto the other rope has a fold in
        // it, measured against the text it is losing.
        state
            .views
            .get_mut(&second)
            .unwrap()
            .folds
            .fold(&Rope::from_str("second\nx\ny\n"), 1, 0, 1);
        assert!(!state.views[&second].folds.is_empty());

        // Save the first one over the second: one path, so one buffer.
        state.apply(Action::SavedAs { doc: a, path: two.clone(), close: None }, &w);

        assert_eq!(state.docs.len(), 1, "not two documents for one path");
        assert_eq!(state.doc_by_path(&two), Some(a));
        assert_eq!(state.doc_by_path(&one), None);
        assert_eq!(state.docs.get(a).unwrap().text.to_string(), "first\n");
        // The write is on its way rather than already done: Save As is the
        // ordinary save now, so the buffer is clean when `FileSaved` says so.
        assert!(state.is_saving(&two), "the write went out");
        // Both tabs are still there, and both now show the one rope.
        assert_eq!(state.win().tabs.len(), 2);
        for tab in state.win().tabs.iter() {
            assert_eq!(state.views.get(&tab.id).unwrap().doc, a);
        }
        // And the folds of the view that changed rope went with the rope they
        // were measured in: a range carried across would hide lines of a file
        // nobody folded. The other view keeps its own.
        assert!(state.views[&second].folds.is_empty());
        assert!(state.views[&first].folds.is_empty());
    }

    /// And that nothing came back about *that file*, which is what a
    /// notification about a file nobody changed is worth.
    ///
    /// Not that the channel stayed empty: it carries every worker's replies,
    /// and `Workers::new` starts the highlighter, which announces the syntax
    /// set as soon as it has parsed it. Whether those two hundred definitions
    /// land inside the quarter second a test watches is a race with how busy
    /// the machine is — which is why "nothing at all" failed on an idle one and
    /// passed under a full test run. So the traffic that is not about this path
    /// is drained and ignored, and only an answer about the file counts.
    fn quiet(rx: &crossbeam_channel::Receiver<Action>, about: &std::path::Path) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_millis(250);
        loop {
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return true;
            }
            let Ok(action) = rx.recv_timeout(left) else {
                return true;
            };
            let named = match &action {
                Action::FileLoaded { path, .. }
                | Action::FileReloaded { path, .. }
                | Action::FileDiffers { path, .. }
                | Action::FileFailed { path, .. }
                | Action::FileIsBinary { path }
                | Action::FileMark { path, .. }
                | Action::FileSaved { path, .. }
                | Action::SaveFailed { path, .. } => path == about,
                // An error is nobody's background chatter: whichever file it is
                // about, a test that expects silence did not expect it.
                Action::Error(_) => true,
                _ => false,
            };
            if named {
                return false;
            }
        }
    }

    /// A save of ours in flight is not re-read, even when the watcher has just
    /// admitted it lost track. The file is half written by definition, and its
    /// own reply is about to say what it holds.
    #[test]
    fn losing_track_does_not_read_a_file_we_are_in_the_middle_of_writing() {
        let dir = crate::testing::temp_root().join(format!("te-lost-saving-{}", std::process::id()));
        let _ = crate::workers::delete::dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.txt");
        std::fs::write(&path, "on disk\n").unwrap();
        let path = crate::disk::real(&path).unwrap();

        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state
            .docs
            .insert(Document::new(Some(path.clone()), Rope::from_str("mine\n")));
        state.open_doc_tab(doc);
        state.saving.insert(0, Saving { path: path.clone(), state: state.docs[doc].history.state(), text: Rope::new(), encoding: None, is_left: false, strays: Vec::new() });

        state.apply(Action::FsLostTrack, &w);
        // The tree relists — that is what losing track means — but nothing
        // answers about the file being written.
        // Only about *this* file: losing track also asks about the editor's
        // own files, which is the point of it.
        let mut answered = false;
        while let Ok(action) = rx.recv_timeout(std::time::Duration::from_millis(300)) {
            answered |= match &action {
                Action::FileReloaded { path: at, .. } | Action::FileDiffers { path: at, .. } => {
                    *at == path
                }
                _ => false,
            };
            state.apply(action, &w);
        }
        assert!(!answered, "a file we are in the middle of writing was read");
        assert_eq!(state.docs[doc].text.to_string(), "mine\n");

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// A watcher that lost events says so, and what is on screen is asked
    /// again — the files that are open and the folders the tree shows. The
    /// kernel's queue overflows under a checkout or an unpack, and everything
    /// derived from the events that were dropped is a guess until something
    /// asks; nothing else ever will.
    #[test]
    fn a_watcher_that_lost_track_asks_again_for_what_is_on_screen() {
        let dir = crate::testing::temp_root().join(format!("te-lost-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.txt");
        std::fs::write(&path, "on disk\n").unwrap();
        let path = crate::disk::real(&path).unwrap();

        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state
            .docs
            .insert(Document::new(Some(path.clone()), Rope::from_str("on disk\n")));
        state.open_doc_tab(doc);

        // Changed while the watcher was not looking: no event will ever name
        // it, and the buffer would sit on text that is no longer the file.
        std::fs::write(&path, "changed while nobody looked\n").unwrap();
        state.apply(Action::FsLostTrack, &w);
        assert!(
            pump(&mut state, &w, &rx, |state| {
                state.docs[doc].text == "changed while nobody looked\n"
            }),
            "the buffer was left on a version of the file that is gone"
        );

        // And a second one, with nothing having changed, says nothing about
        // that file: asking again is not the same as reloading. (It does ask
        // about the editor's own files, which is the other half of what losing
        // track means, so this looks only at the one that matters here.)
        state.apply(Action::FsLostTrack, &w);
        let mut answered = false;
        while let Ok(action) = rx.recv_timeout(std::time::Duration::from_millis(300)) {
            answered |= match &action {
                Action::FileReloaded { path: at, .. } | Action::FileDiffers { path: at, .. } => {
                    *at == path
                }
                _ => false,
            };
        }
        assert!(!answered, "asking again answered a file that did not change");

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// A file changed by something else follows the disk when nothing here
    /// would be lost, and asks when something would — once per change, and only
    /// when the file really did change.
    #[test]
    fn a_file_changed_underneath_asks_only_when_there_is_work_to_lose() {
        let dir = crate::testing::temp_root().join(format!("te-conflict-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.txt");
        std::fs::write(&path, "on disk\n").unwrap();
        let path = crate::disk::real(&path).unwrap();

        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state
            .docs
            .insert(Document::new(Some(path.clone()), Rope::from_str("on disk\n")));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();

        // Clean: it follows the disk, and asks nothing.
        std::fs::write(&path, "theirs\n").unwrap();
        state.apply(Action::FsChanged(vec![(path.clone(), crate::workers::lsp::Touch::Changed)]), &w);
        assert!(
            pump(&mut state, &w, &rx, |state| {
                state.docs[doc].text == "theirs\n"
            }),
            "an untouched buffer did not follow the disk"
        );
        assert!(state.win().dialog.is_none(), "nothing to lose, nothing to ask");
        assert!(state.conflicts.is_empty());

        // A notification about a file nobody changed is not a change. This is
        // the whole of it: the buffer is edited, so there would be something to
        // lose — and there is still nothing to ask, because the file is what
        // this buffer last read.
        state.apply(Action::Edit { tab, op: EditOp::Paste("mine".into()) }, &w);
        state.apply(Action::FsChanged(vec![(path.clone(), crate::workers::lsp::Touch::Changed)]), &w);
        assert!(quiet(&rx, &path), "a file that did not change asked the user a question");
        assert!(state.win().dialog.is_none());

        // Dirty and really changed: it asks, and the answer that loses nothing
        // is the default.
        std::fs::write(&path, "theirs again\n").unwrap();
        state.apply(Action::FsChanged(vec![(path.clone(), crate::workers::lsp::Touch::Changed)]), &w);
        assert!(pump(&mut state, &w, &rx, |state| state.win().dialog.is_some()));
        let dialog = state.win().dialog.as_ref().expect("it asks");
        assert_eq!(dialog.buttons.len(), 3);
        assert_eq!(dialog.default, dialog.cancel, "Enter and Escape both keep the work");
        assert_eq!(dialog.buttons[dialog.default].caption, "Keep Mine");

        // A second event about the same change does not ask again.
        state.apply(Action::FsChanged(vec![(path.clone(), crate::workers::lsp::Touch::Changed)]), &w);
        assert!(pump(&mut state, &w, &rx, |state| state.win().dialog.is_some()));

        // "Keep Mine" leaves the buffer alone and lets the *next* change ask.
        state.apply(Action::AnswerDialog(2), &w);
        assert!(state.win().dialog.is_none());
        assert!(state.conflicts.is_empty());
        assert_eq!(state.docs[doc].text.to_string(), "minetheirs\n");

        std::fs::write(&path, "theirs once more\n").unwrap();
        state.apply(Action::FsChanged(vec![(path.clone(), crate::workers::lsp::Touch::Changed)]), &w);
        assert!(
            pump(&mut state, &w, &rx, |state| state.win().dialog.is_some()),
            "a new change is a new question"
        );

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// A folder shown by a window that is not the focused one still keeps up.
    ///
    /// The watches are the union of every window's, so events arrive for
    /// folders the window in front is not showing — and the listing they
    /// correct is shared, so one relist answers for all of them. Asking only
    /// the focused window left the other one drawing rows for files that were
    /// no longer there.
    #[test]
    fn a_folder_shown_by_another_window_is_relisted_too() {
        let dir = crate::testing::temp_root().join(format!("te-twowin-{}", std::process::id()));
        let _ = crate::workers::delete::dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join("one.txt"), "one\n").unwrap();
        let dir = crate::disk::real(&dir).unwrap();

        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        // The second window is the one showing the folder; the first is
        // focused and shows nothing.
        state.apply(Action::NewWindow, &w);
        let windows: Vec<WindowId> = state.windows.iter().map(|win| win.id).collect();
        assert_eq!(windows.len(), 2);
        state.window = windows[1];
        state.win_mut().tree.add_root(dir.clone(), true);

        state.win_mut().tree.expand(&crate::state::filetree::Place::root(dir.clone()));
        state.window = windows[0];

        // Something appears in it while the other window is in front.
        std::fs::write(dir.join("two.txt"), "two\n").unwrap();
        state.apply(Action::FsChanged(vec![(dir.join("two.txt"), crate::workers::lsp::Touch::Changed)]), &w);
        assert!(
            pump(&mut state, &w, &rx, |state| {
                state.tree_cache.listing(&dir).is_some_and(|listing| {
                    listing.entries.iter().any(|entry| entry.name == "two.txt")
                })
            }),
            "the window behind is still drawing the folder as it was"
        );

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// A file that was deleted is not read back, and says nothing.
    ///
    /// The watcher reports the deletion like any other change; the buffer keeps
    /// what it has, and the row goes from the tree. What must not happen is an
    /// error in front of the user about a file they just deleted — and the
    /// question of whether it is still there is not asked on the UI thread at
    /// all, since the worker is about to open it anyway.
    #[test]
    fn a_deleted_file_is_not_read_back_and_says_nothing() {
        let dir = crate::testing::temp_root().join(format!("te-deleted-{}", std::process::id()));
        let _ = crate::workers::delete::dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gone.txt");
        std::fs::write(&path, "here\n").unwrap();
        let path = crate::disk::real(&path).unwrap();

        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state
            .docs
            .insert(Document::new(Some(path.clone()), Rope::from_str("here\n")));
        state.open_doc_tab(doc);
        // It has been read once, so the editor knows what it held.
        state.docs[doc].disk = Some(crate::workers::fs::mark("here\n"));

        crate::workers::delete::file(&path).unwrap();
        state.apply(Action::FsChanged(vec![(path.clone(), crate::workers::lsp::Touch::Changed)]), &w);
        assert!(quiet(&rx, &path), "a deleted file was answered");
        assert_eq!(state.docs[doc].text.to_string(), "here\n", "the buffer kept it");

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// A buffer whose file was deleted under it is the only copy left, so the
    /// tab says it is unsaved; the file coming back as it was makes it clean.
    #[test]
    fn a_deleted_file_leaves_its_buffer_unsaved_until_it_comes_back() {
        let dir = crate::testing::temp_root().join(format!("te-gone-{}", std::process::id()));
        let _ = crate::workers::delete::dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("gone.txt");
        std::fs::write(&path, "here\n").unwrap();
        let path = crate::disk::real(&path).unwrap();

        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state
            .docs
            .insert(Document::new(Some(path.clone()), Rope::from_str("here\n")));
        state.open_doc_tab(doc);
        state.docs[doc].disk = Some(crate::workers::fs::mark("here\n"));
        assert!(!state.docs[doc].is_dirty());

        let settle = |state: &mut AppState, unsaved: bool| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            while state.docs[doc].is_dirty() != unsaved && std::time::Instant::now() < deadline {
                if let Ok(action) = rx.recv_timeout(std::time::Duration::from_millis(50)) {
                    state.apply(action, &w);
                }
            }
        };
        crate::workers::delete::file(&path).unwrap();
        state.apply(Action::FsChanged(vec![(path.clone(), crate::workers::lsp::Touch::Changed)]), &w);
        settle(&mut state, true);
        assert!(state.docs[doc].is_dirty(), "the buffer is all that is left");
        assert_eq!(state.docs[doc].text.to_string(), "here\n");

        std::fs::write(&path, "here\n").unwrap();
        state.apply(Action::FsChanged(vec![(path.clone(), crate::workers::lsp::Touch::Changed)]), &w);
        settle(&mut state, false);
        assert!(!state.docs[doc].is_dirty(), "the file is back as the buffer has it");

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// Deleting a file closes what was showing it — unless there is unsaved
    /// work in it, which is the last copy of what the user wrote.
    ///
    /// The tab that stays is not an oversight: the file is gone, so saving that
    /// buffer is the only way what is in it survives, and a delete that closed
    /// it would have thrown away work nobody asked it to touch. The tab that
    /// goes is the fifth rule's other half — left open, it can still be saved,
    /// and a save would write the deleted file back into existence.
    ///
    /// A folder counts for everything under it, and the answer comes out of
    /// `docs` rather than off the disk: nothing walks what was deleted.
    #[test]
    fn deleting_a_file_closes_the_tabs_onto_it_and_keeps_the_dirty_one() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();

        let clean = state.docs.insert(Document::new(
            Some(PathBuf::from("/p/src/gone.rs")),
            Rope::from_str("here\n"),
        ));
        let dirty = state.docs.insert(Document::new(
            Some(PathBuf::from("/p/src/deep/edited.rs")),
            Rope::from_str("here\n"),
        ));
        let other = state.docs.insert(Document::new(
            Some(PathBuf::from("/p/kept.rs")),
            Rope::from_str("here\n"),
        ));
        for doc in [clean, dirty, other] {
            state.open_doc_tab(doc);
        }
        // A second view of the file that is about to go: both are onto a name
        // that has gone, so both go.
        let clean_tab = state.win().tabs[0].id;
        state.apply(Action::CloneTab(0), &w);
        let dirty_tab = state
            .win()
            .tabs
            .iter()
            .find(|tab| state.views[&tab.id].doc == dirty)
            .map(|tab| tab.id)
            .expect("the edited file has a tab");
        state.apply(
            Action::Edit {
                tab: dirty_tab,
                op: EditOp::Paste("mine".into()),
            },
            &w,
        );
        assert!(state.docs[dirty].is_dirty(), "the edited one counts as dirty");
        assert_eq!(state.win().tabs.len(), 4);

        // The folder, not the file: what is under it goes with it.
        state.apply(Action::PathsDeleted(vec![PathBuf::from("/p/src")]), &w);

        let open: Vec<PathBuf> = state
            .win()
            .tabs
            .iter()
            .filter_map(|tab| state.views.get(&tab.id))
            .filter_map(|view| state.docs.get(view.doc))
            .filter_map(|doc| doc.path.clone())
            .collect();
        assert_eq!(
            open,
            vec![
                PathBuf::from("/p/src/deep/edited.rs"),
                PathBuf::from("/p/kept.rs")
            ],
            "the clean tabs went and the dirty one stayed"
        );
        assert!(!state.views.contains_key(&clean_tab), "both views of it went");
        assert!(!state.docs.contains_key(clean), "and the buffer with them");
        assert!(state.docs.contains_key(dirty), "the edited buffer is still here");
    }

    /// A read that was already on its way when the user saved does not land on
    /// top of the save.
    ///
    /// The triage will not ask for a read while a write is in flight, but a
    /// read asked for a moment *before* the save can still be in the worker
    /// when it goes out. What it found is the file as it was before our write,
    /// so following it would put the buffer back to what the disk is about to
    /// stop holding — and would leave the file and the buffer disagreeing about
    /// which is which.
    #[test]
    fn an_answer_that_crossed_a_save_of_ours_is_dropped() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let path = state.docs[doc].path.clone().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("mine".into()) }, &w);
        let mine = state.docs[doc].text.to_string();

        // The save goes out; the reply has not come back yet.
        state.saving.insert(0, Saving { path: path.clone(), state: state.docs[doc].history.state(), text: Rope::new(), encoding: None, is_left: false, strays: Vec::new() });

        // A read that started before it, arriving now.
        state.apply(
            Action::FileReloaded {
                path: path.clone(),
                text: "what was on disk before\n".into(),
                disk: None, compared: None,
            },
            &w,
        );
        assert_eq!(state.docs[doc].text.to_string(), mine, "the save was undone by a read");

        // And the question form of it, which would have asked about a change
        // that is ours.
        state.apply(Action::FileDiffers { path, disk: None }, &w);
        assert!(state.win().dialog.is_none(), "asked about our own save");
    }

    /// A sidebar over a real folder, with real workers behind it.
    struct ShownFolder {
        state: AppState,
        w: Workers,
        rx: crossbeam_channel::Receiver<Action>,
        root: PathBuf,
        how: Follow,
    }

    impl ShownFolder {
        fn new(name: &str, inside: &[&str]) -> ShownFolder {
            ShownFolder::followed(Follow::Here, name, inside)
        }

        fn followed(how: Follow, name: &str, inside: &[&str]) -> ShownFolder {
            let root = crate::testing::temp_path(name);
            for dir in inside {
                std::fs::create_dir_all(root.join(dir)).unwrap();
            }
            let (mut w, rx) = Workers::new();
            match how {
                Follow::Here => {}
                Follow::Checked => w.fs = crate::workers::fs::spawn_checked(w.actions.clone()),
                #[cfg(target_os = "linux")]
                Follow::Told => w.fs = crate::workers::fs::spawn_told(w.actions.clone()),
            }
            let mut shown = ShownFolder { state: AppState::default(), w, rx, root, how };
            shown.state.apply(shown_root(shown.root.clone()), &shown.w);
            shown
        }

        fn toggle(&mut self, dir: &str) {
            let path = self.root.join(dir);
            self.state.apply(Action::ToggleDir { root: None, path }, &self.w);
        }

        fn rows(&self) -> Vec<String> {
            self.state
                .win()
                .tree
                .rows(&self.state.tree_cache)
                .iter()
                .filter_map(|row| Some(row.entry.path.strip_prefix(&self.root).ok()?.to_string_lossy().replace('\\', "/")))
                .filter(|row| !row.is_empty())
                .collect()
        }

        /// Take what the workers say until it has come to this.
        #[track_caller]
        fn until(&mut self, what: &str, done: impl Fn(&ShownFolder) -> bool) {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while !done(self) {
                assert!(std::time::Instant::now() < deadline, "never {what}, {:?}; the sidebar shows {:?}", self.how, self.rows());
                self.next();
            }
        }

        /// Take the next thing the workers say, or have them look when they
        /// have nothing to say, as coming back to the window does.
        fn next(&mut self) {
            match self.rx.recv_timeout(std::time::Duration::from_millis(20)) {
                Ok(action) => self.state.apply(action, &self.w),
                Err(_) => self.w.fs.attend(true),
            }
            self.state.sync_doc_watches(&self.w);
        }

        /// Until what is wanted now is followed: only what happens after is
        /// heard of, and a listing is answered after the requests before it.
        fn settle(&mut self) {
            let nowhere = crate::testing::temp_path("settled");
            self.w.fs.list_dir(nowhere.clone());
            self.until("settled", |shown| shown.state.tree_cache.has_listing(&nowhere));
        }

        /// Until the rows under the root are these.
        #[track_caller]
        fn until_rows(&mut self, wanted: &[&str]) {
            self.until(&format!("{wanted:?}"), |shown| shown.rows() == wanted);
        }
    }

    /// How the disk is followed: as it is here, as it is on Windows, or as it is on a Mac.
    #[derive(Clone, Copy, PartialEq, Debug)]
    enum Follow {
        Here,
        Checked,
        #[cfg(target_os = "linux")]
        Told,
    }

    const EITHER: [Follow; if cfg!(target_os = "linux") { 3 } else { 2 }] = [
        Follow::Here,
        Follow::Checked,
        #[cfg(target_os = "linux")]
        Follow::Told,
    ];

    /// A folder taken away and made again is another folder under that name:
    /// it and the open ones in it are listed and watched as they are now.
    #[test]
    fn a_folder_that_comes_back_is_still_followed() {
        for how in EITHER {
            let mut shown = ShownFolder::followed(how, "tree-comes-back", &["a/b/old"]);
            shown.toggle("a");
            shown.toggle("a/b");
            shown.until_rows(&["a", "a/b", "a/b/old"]);
            // As a file manager's trash does: the folder lives on elsewhere.
            crate::testing::rename(&shown.root.join("a"), &crate::testing::temp_path("tree-comes-back-trash")).unwrap();
            shown.until_rows(&[]);
            std::fs::create_dir_all(shown.root.join("a/b/new")).unwrap();
            shown.until_rows(&["a", "a/b", "a/b/new"]);
            crate::workers::delete::dir_all(&shown.root.join("a/b/new")).unwrap();
            shown.until_rows(&["a", "a/b"]);
        }
    }

    /// A root deleted just as the folders watched change is seen to be gone.
    #[test]
    fn a_root_that_goes_as_another_folder_shuts_is_missing() {
        for how in EITHER {
            let mut shown = ShownFolder::followed(how, "tree-goes", &["root/a/b"]);
            let outer = shown.root.clone();
            shown.root = outer.join("root");
            shown.state.apply(Action::RemoveTreeRoot(outer), &shown.w);
            shown.state.apply(shown_root(shown.root.clone()), &shown.w);
            for _ in 0..12 {
                std::fs::create_dir_all(shown.root.join("a/b")).unwrap();
                shown.until_rows(&["a"]);
                shown.toggle("a");
                shown.until_rows(&["a", "a/b"]);
                shown.toggle("a");
                crate::workers::delete::dir_all(&shown.root).unwrap();
                shown.until("missing", |shown| shown.state.tree_cache.listing(&shown.root).is_some_and(|listing| listing.is_missing()));
            }
        }
    }

    /// To watch one more, a Mac begins all of its watching again.
    #[test]
    fn what_happens_as_another_folder_opens_is_seen() {
        for how in EITHER {
            let folders: Vec<String> = (0..12).map(|n| format!("b{n:02}")).collect();
            let mut shown = ShownFolder::followed(how, "tree-opening", &folders.iter().map(String::as_str).chain(["a"]).collect::<Vec<_>>());
            shown.toggle("a");
            shown.until_rows(&std::iter::once("a").chain(folders.iter().map(String::as_str)).collect::<Vec<_>>());
            for (n, folder) in folders.iter().enumerate() {
                let file = shown.root.join(format!("a/{n:02}"));
                match n % 2 {
                    0 => {
                        std::fs::write(file, "").unwrap();
                        shown.toggle(folder);
                    }
                    _ => {
                        shown.toggle(folder);
                        std::fs::write(file, "").unwrap();
                    }
                }
            }
            let files: Vec<String> = (0..folders.len()).map(|n| format!("a/{n:02}")).collect();
            shown.until_rows(&std::iter::once("a").chain(files.iter().map(String::as_str)).chain(folders.iter().map(String::as_str)).collect::<Vec<_>>());
        }
    }

    /// What a program we ran did is shown when it ends, and not when the disk
    /// would have been looked at next, which is long with nobody here.
    #[test]
    fn what_a_program_we_ran_did_is_shown_when_it_ends() {
        // A watcher of the system's own waits for nobody.
        for how in EITHER.into_iter().filter(|how| *how != Follow::Here || cfg!(target_os = "macos")) {
            let mut shown = ShownFolder::followed(how, "ran-programs", &["a"]);
            shown.settle();
            shown.w.fs.attend(false);
            let wait = |shown: &mut ShownFolder, name: &str, within: u64| {
                let until = std::time::Instant::now() + std::time::Duration::from_secs(within);
                while !shown.rows().iter().any(|row| row == name) {
                    let action = shown.rx.recv_deadline(until).unwrap_or_else(|_| panic!("{name} is not shown"));
                    shown.state.apply(action, &shown.w);
                }
            };
            // Seen by a round, so that the next is as far away as it can be.
            std::fs::write(shown.root.join("before"), "").unwrap();
            wait(&mut shown, "before", 20);

            // A server that is asked to do something, until it answers.
            let ask = PendingAsk { quiet: Some(shown.w.fs.quiet()), ..PendingAsk::new(Ask::Actions, crate::state::tab::TabId(0), 0, Default::default(), 0) };
            let request = shown.state.file(ask);
            std::fs::write(shown.root.join("command"), "").unwrap();
            shown.state.apply(Action::LspReply { request, reply: LspReply::Done }, &shown.w);
            wait(&mut shown, "command", 3);

            // Nothing is looked at while one of them is running, and once after.
            let running = [shown.w.fs.quiet().wait(), shown.w.fs.quiet().wait()];
            std::fs::write(shown.root.join("ran"), "").unwrap();
            for quiet in running {
                shown.w.fs.attend(true);
                let until = std::time::Instant::now() + std::time::Duration::from_millis(1200);
                while let Ok(action) = shown.rx.recv_deadline(until) {
                    assert!(!matches!(action, Action::FsChanged(_)), "looked while one was running");
                    shown.state.apply(action, &shown.w);
                }
                drop(quiet);
            }
            wait(&mut shown, "ran", 3);

            let run = crate::git::Run {
                op: crate::git::Op::Init,
                root: shown.root.clone(),
                rel: vec![],
                title: String::new(),
                steps: vec![crate::git::Step::Ignore(vec!["x".into()])],
                syntax: None,
                tab: false,
            };
            shown.w.fs.attend(false);
            crate::workers::git::run(&shown.w.actions, shown.w.fs.quiet(), 0, run, Default::default());
            wait(&mut shown, ".gitignore", 3);
        }
    }

    /// A link in the sidebar that is made to lead elsewhere shows what is there.
    #[test]
    fn a_link_that_leads_elsewhere_is_followed() {
        #[cfg(unix)]
        use std::os::unix::fs::symlink as link;
        #[cfg(windows)]
        use crate::workers::fs::junction::make as link;
        for how in EITHER {
            let mut shown = ShownFolder::followed(how, "tree-link", &["one/old", "two/new"]);
            let (one, two, at) = (shown.root.join("one"), shown.root.join("two"), shown.root.join("way"));
            link(&one, &at).unwrap();
            shown.until_rows(&["one", "two", "way"]);
            shown.toggle("way");
            shown.until_rows(&["one", "two", "way", "way/old"]);
            #[cfg(unix)]
            crate::workers::delete::file(&at).unwrap();
            #[cfg(windows)]
            crate::workers::delete::empty_dir(&at).unwrap();
            link(&two, &at).unwrap();
            shown.until_rows(&["one", "two", "way", "way/new"]);
            std::fs::create_dir(two.join("newer")).unwrap();
            shown.until_rows(&["one", "two", "way", "way/new", "way/newer"]);
        }
    }

    /// The same with nothing seen in between, which is one change to the watcher.
    #[test]
    fn a_folder_replaced_at_once_is_still_followed() {
        for how in EITHER {
            let mut shown = ShownFolder::followed(how, "tree-replaced", &["a/old", "next/new"]);
            shown.toggle("a");
            shown.until_rows(&["a", "a/old", "next"]);
            crate::testing::rename(&shown.root.join("a"), &crate::testing::temp_path("tree-replaced-trash")).unwrap();
            crate::testing::rename(&shown.root.join("next"), &shown.root.join("a")).unwrap();
            shown.until_rows(&["a", "a/new"]);
            crate::workers::delete::dir_all(&shown.root.join("a/new")).unwrap();
            shown.until_rows(&["a"]);
        }
    }

    /// Nobody watches an open folder inside a shut one, so opening the outer
    /// one asks about both.
    #[test]
    fn opening_a_folder_lists_the_open_ones_in_it() {
        let mut shown = ShownFolder::new("tree-reopened", &["a/b/gone"]);
        shown.toggle("a");
        shown.toggle("a/b");
        shown.until_rows(&["a", "a/b", "a/b/gone"]);
        shown.toggle("a");
        shown.until_rows(&["a"]);
        // The watches are off once a listing asked for after them is here.
        shown.w.fs.list_dir(shown.root.clone());
        while !matches!(shown.rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap(), Action::DirListed { path, .. } if path == shown.root) {}
        crate::workers::delete::dir_all(&shown.root.join("a/b/gone")).unwrap();
        shown.toggle("a");
        shown.until_rows(&["a", "a/b"]);
    }

    /// A tab keeps its buffer through what another program does to the file:
    /// writes it, renames it, writes it under the new name, renames its folder.
    #[test]
    fn a_tab_follows_its_file_through_what_others_do() {
        for how in EITHER {
            let mut shown = ShownFolder::followed(how, "tab-followed", &["a"]);
            shown.toggle("a");
            let root = shown.root.clone();
            std::fs::write(root.join("a/one"), "first").unwrap();
            shown.until_rows(&["a", "a/one"]);
            shown.state.apply(Action::OpenPath(root.join("a/one")), &shown.w);
            let holds = |shown: &ShownFolder, path: &str, text: &str| {
                let doc = shown.state.docs.values().find(|doc| doc.path == Some(root.join(path)));
                shown.state.docs.len() == 1 && doc.is_some_and(|doc| doc.text == text)
            };
            shown.until("opened", |shown| holds(shown, "a/one", "first"));
            shown.settle();
            std::fs::write(root.join("a/one"), "the second").unwrap();
            shown.until("read again", |shown| holds(shown, "a/one", "the second"));
            crate::testing::rename(&root.join("a/one"), &root.join("a/two")).unwrap();
            std::fs::write(root.join("a/two"), "and the third").unwrap();
            shown.until("renamed", |shown| holds(shown, "a/two", "and the third"));
            crate::testing::rename(&root.join("a"), &root.join("z")).unwrap();
            shown.until("moved with its folder", |shown| holds(shown, "z/two", "and the third"));
            shown.settle();
            std::fs::write(root.join("z/two"), "the fourth and last").unwrap();
            shown.until("still read", |shown| holds(shown, "z/two", "the fourth and last"));
            crate::workers::delete::file(&root.join("z/two")).unwrap();
            shown.until("gone", |shown| shown.state.docs.values().all(|doc| doc.gone));
        }
    }

    /// What was typed and not saved stays through a rename by another program,
    /// and is saved where the file is now: the old name does not come back.
    #[test]
    fn unsaved_text_goes_with_a_file_others_rename() {
        for how in EITHER {
            let mut shown = ShownFolder::followed(how, "tab-unsaved", &["a"]);
            shown.toggle("a");
            let root = shown.root.clone();
            std::fs::write(root.join("a/one"), "disk").unwrap();
            shown.until_rows(&["a", "a/one"]);
            shown.state.apply(Action::OpenPath(root.join("a/one")), &shown.w);
            shown.until("opened", |shown| shown.state.docs.values().any(|doc| doc.text == "disk"));
            shown.settle();
            let view = shown.state.active_tab_id().unwrap();
            shown.state.apply(Action::Edit { tab: view, op: EditOp::Insert("typed ".into()) }, &shown.w);
            crate::testing::rename(&root.join("a/one"), &root.join("a/two")).unwrap();
            shown.until("renamed", |shown| shown.state.docs.values().any(|doc| doc.path == Some(root.join("a/two"))));
            let doc = shown.state.docs.values().next().unwrap();
            assert!(doc.text == "typed disk" && doc.edited() && !doc.gone, "{how:?}");
            shown.state.apply(Action::Save { format: false }, &shown.w);
            shown.until("saved", |shown| shown.state.docs.values().all(|doc| !doc.is_dirty()));
            assert_eq!(std::fs::read_to_string(root.join("a/two")).unwrap().trim_end(), "typed disk", "{how:?}");
            assert!(!root.join("a/one").exists(), "{how:?}");
            assert_eq!(shown.state.docs.len(), 1);
        }
    }

    /// A rename made here is known before the disk is looked at, which says it
    /// again and must not say it of what has the old name by then.
    #[test]
    fn a_rename_made_here_is_not_taken_for_another() {
        for how in EITHER {
            let mut shown = ShownFolder::followed(how, "tab-ours", &["a"]);
            let root = shown.root.clone();
            std::fs::write(root.join("one"), "first").unwrap();
            shown.until_rows(&["a", "one"]);
            shown.state.apply(Action::OpenPath(root.join("one")), &shown.w);
            let holds = |shown: &ShownFolder, name: &str, text: &str| {
                shown.state.docs.values().any(|doc| doc.path == Some(root.join(name)) && doc.text == text)
            };
            shown.until("opened", |shown| holds(shown, "one", "first"));
            shown.settle();
            shown.w.fs.rename(root.join("one"), root.join("two"));
            shown.until("renamed", |shown| holds(shown, "two", "first"));
            std::fs::write(root.join("one"), "another").unwrap();
            shown.state.apply(Action::OpenPath(root.join("one")), &shown.w);
            shown.until("both open", |shown| holds(shown, "one", "another"));
            shown.settle();
            // Heard of only after everything before it.
            std::fs::create_dir_all(root.join("b")).unwrap();
            shown.until_rows(&["a", "b", "one", "two"]);
            assert!(holds(&shown, "one", "another") && holds(&shown, "two", "first"), "{how:?}");
        }
    }

    /// One thing another program does to a folder `a` that is shown, with `one`
    /// and `two` in it open and nothing else.
    struct Beside {
        what: &'static str,
        does: fn(&Path),
        /// The rows after it.
        rows: &'static [&'static str],
        /// Where each tab is after it and what it holds; `None` for a file that is gone.
        tabs: &'static [(&'static str, Option<&'static str>)],
        hows: &'static [Follow],
    }

    /// What other programs do, whole and at once, comes to the same however the
    /// disk is followed.
    #[test]
    fn what_other_programs_do_comes_to_what_the_disk_holds() {
        use crate::testing::rename;
        use crate::workers::delete;
        fn mv(from: PathBuf, to: PathBuf) {
            rename(&from, &to).unwrap();
        }
        fn write(path: PathBuf, text: &str) {
            std::fs::write(path, text).unwrap();
        }
        let cases = [
            Beside {
                what: "swap",
                does: |a| {
                    mv(a.join("one"), a.join("aside"));
                    mv(a.join("two"), a.join("one"));
                    mv(a.join("aside"), a.join("two"));
                },
                rows: &["a", "a/one", "a/two"],
                tabs: &[("a/one", Some("text of two")), ("a/two", Some("text 1"))],
                hows: &EITHER,
            },
            Beside {
                what: "save-over",
                does: |a| {
                    write(a.join("one.tmp"), "saved over");
                    mv(a.join("one.tmp"), a.join("one"));
                },
                rows: &["a", "a/one", "a/two"],
                tabs: &[("a/one", Some("saved over")), ("a/two", Some("text of two"))],
                hows: &EITHER,
            },
            Beside {
                what: "save-aside",
                does: |a| {
                    mv(a.join("one"), a.join("one~"));
                    write(a.join("one"), "saved anew");
                },
                rows: &["a", "a/one", "a/one~", "a/two"],
                tabs: &[("a/one", Some("saved anew")), ("a/two", Some("text of two"))],
                hows: &EITHER,
            },
            Beside {
                what: "delete-and-make",
                does: |a| {
                    delete::file(&a.join("one")).unwrap();
                    write(a.join("one"), "made again");
                },
                rows: &["a", "a/one", "a/two"],
                tabs: &[("a/one", Some("made again")), ("a/two", Some("text of two"))],
                hows: &EITHER,
            },
            Beside {
                what: "delete-folder",
                does: |a| delete::dir_all(a).unwrap(),
                rows: &[],
                tabs: &[("a/one", None), ("a/two", None)],
                hows: &EITHER,
            },
            Beside {
                what: "rename-folder-and-write",
                does: |a| {
                    let z = a.with_file_name("z");
                    mv(a.to_path_buf(), z.clone());
                    write(z.join("one"), "written after");
                },
                rows: &["z", "z/one", "z/two"],
                tabs: &[("z/one", Some("written after")), ("z/two", Some("text of two"))],
                hows: &EITHER,
            },
            Beside {
                what: "take-out-of-renamed",
                does: |a| {
                    let z = a.with_file_name("z");
                    mv(a.to_path_buf(), z.clone());
                    mv(z.join("one"), a.with_file_name("out"));
                },
                rows: &["z", "z/two", "out"],
                tabs: &[("out", Some("text 1")), ("z/two", Some("text of two"))],
                // inotify's watch goes with the old name, and where the file went is
                // then said by nobody: there its tab keeps the text, as one deleted.
                hows: &[Follow::Checked],
            },
            Beside {
                what: "capitals",
                does: |a| mv(a.join("one"), a.join("One")),
                rows: &["a", "a/One", "a/two"],
                tabs: &[("a/One", Some("text 1")), ("a/two", Some("text of two"))],
                hows: &EITHER,
            },
            Beside {
                what: "rename-twice",
                does: |a| {
                    mv(a.join("one"), a.join("between"));
                    mv(a.join("between"), a.join("three"));
                },
                rows: &["a", "a/three", "a/two"],
                tabs: &[("a/three", Some("text 1")), ("a/two", Some("text of two"))],
                hows: &EITHER,
            },
            Beside {
                what: "there-and-back",
                does: |a| {
                    let z = a.with_file_name("z");
                    mv(a.to_path_buf(), z.clone());
                    mv(z, a.to_path_buf());
                    write(a.join("one"), "and written");
                },
                rows: &["a", "a/one", "a/two"],
                tabs: &[("a/one", Some("and written")), ("a/two", Some("text of two"))],
                hows: &EITHER,
            },
            Beside {
                what: "rename-over",
                does: |a| {
mv(a.join("one"), a.join("two"));
                },
                rows: &["a", "a/two"],
                tabs: &[("a/two", Some("text 1"))],
                hows: &EITHER,
            },
            Beside {
                what: "empty",
                does: |a| {
write(a.join("one"), "");
                },
                rows: &["a", "a/one", "a/two"],
                tabs: &[("a/one", Some("")), ("a/two", Some("text of two"))],
                hows: &EITHER,
            },
            Beside {
                what: "burst",
                does: |a| {
for n in 0..200 {
                        write(a.join("one"), &format!("write {n}"));
                    }
                    write(a.join("one"), "the last of them");
                },
                rows: &["a", "a/one", "a/two"],
                tabs: &[("a/one", Some("the last of them")), ("a/two", Some("text of two"))],
                hows: &EITHER,
            },
            Beside {
                what: "remake-folder",
                does: |a| {
delete::dir_all(a).unwrap();
                    std::fs::create_dir_all(a).unwrap();
                    write(a.join("one"), "made anew");
                    write(a.join("two"), "text of two");
                },
                rows: &["a", "a/one", "a/two"],
                tabs: &[("a/one", Some("made anew")), ("a/two", Some("text of two"))],
                hows: &EITHER,
            },
            Beside {
                what: "replace-folder",
                does: |a| {
let next = a.with_file_name("next");
                    std::fs::create_dir_all(&next).unwrap();
                    write(next.join("one"), "one of the next");
                    write(next.join("two"), "two of the next");
                    mv(a.to_path_buf(), a.with_file_name("old"));
                    mv(next, a.to_path_buf());
                },
                rows: &["a", "a/one", "a/two", "old"],
                tabs: &[("a/one", Some("one of the next")), ("a/two", Some("two of the next"))],
                hows: &EITHER,
            },
            Beside {
                what: "to-the-folder-above",
                does: |a| {
mv(a.join("one"), a.with_file_name("one"));
                },
                rows: &["a", "a/two", "one"],
                tabs: &[("one", Some("text 1")), ("a/two", Some("text of two"))],
                hows: &EITHER,
            },
            Beside {
                what: "folder-in-its-place",
                does: |a| {
delete::file(&a.join("one")).unwrap();
                    std::fs::create_dir_all(a.join("one")).unwrap();
                },
                rows: &["a", "a/one", "a/two"],
                tabs: &[("a/one", None), ("a/two", Some("text of two"))],
                hows: &EITHER,
            },
        ];
        // Each on its own folder, and all at once: most of it is waiting.
        std::thread::scope(|scope| {
            for (case, how) in cases.iter().flat_map(|case| case.hows.iter().map(move |how| (case, *how))) {
                scope.spawn(move || {
                    let mut shown = ShownFolder::followed(how, &format!("beside-{}", case.what), &["a"]);
                    let root = shown.root.clone();
                    write(root.join("a/one"), "text 1");
                    write(root.join("a/two"), "text of two");
                    shown.toggle("a");
                    shown.until_rows(&["a", "a/one", "a/two"]);
                    let tabs_are = |shown: &ShownFolder, tabs: &[(&str, Option<&str>)]| {
                        shown.state.docs.len() == tabs.len()
                            && tabs.iter().all(|(path, text)| {
                                let doc = shown.state.docs.values().find(|doc| doc.path == Some(root.join(path)));
                                doc.is_some_and(|doc| text.map_or(doc.gone, |text| !doc.gone && doc.text == text))
                            })
                    };
                    for name in ["a/one", "a/two"] {
                        shown.state.apply(Action::OpenPath(root.join(name)), &shown.w);
                    }
                    shown.until("opened", |shown| tabs_are(shown, &[("a/one", Some("text 1")), ("a/two", Some("text of two"))]));
                    shown.settle();
                    (case.does)(&root.join("a"));
                    let said = |shown: &ShownFolder| {
                        shown.state.docs.values().map(|doc| (doc.path.clone(), doc.text.to_string(), doc.gone)).collect::<Vec<_>>()
                    };
                    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
                    while !(shown.rows() == case.rows && tabs_are(&shown, case.tabs)) {
                        assert!(std::time::Instant::now() < deadline, "{}, {how:?}: {:?} {:?}", case.what, shown.rows(), said(&shown));
                        shown.next();
                    }
                });
            }
        });
    }

    /// `a/one` and `a/two` open from a shown folder `a`, and followed.
    fn two_open(how: Follow, name: &str) -> ShownFolder {
        let mut shown = ShownFolder::followed(how, name, &["a"]);
        for (path, text) in [("a/one", "one"), ("a/two", "two")] {
            std::fs::write(shown.root.join(path), text).unwrap();
        }
        shown.toggle("a");
        shown.until_rows(&["a", "a/one", "a/two"]);
        for path in ["a/one", "a/two"] {
            let path = shown.root.join(path);
            shown.state.apply(Action::OpenPath(path.clone()), &shown.w);
            shown.until("opened", |shown| shown.state.doc_by_path(&path).is_some());
        }
        shown.settle();
        shown
    }

    /// Whatever others do to a file, what was typed and not saved is still in a
    /// tab, and said to be unsaved.
    #[test]
    fn what_others_do_never_loses_unsaved_text() {
        use crate::testing::rename;
        type Does = (&'static str, fn(&Path), &'static str);
        let cases: [Does; 6] = [
            ("deleted", |a| crate::workers::delete::file(&a.join("two")).unwrap(), "a/two"),
            ("folder-deleted", |a| crate::workers::delete::dir_all(a).unwrap(), "a/two"),
            ("written", |a| std::fs::write(a.join("two"), "by another").unwrap(), "a/two"),
            ("folder-renamed", |a| rename(a, &a.with_file_name("z")).unwrap(), "z/two"),
            ("replaced", |a| {
                std::fs::write(a.join("new"), "by another").unwrap();
                rename(&a.join("new"), &a.join("two")).unwrap();
            }, "a/two"),
            // The other open file has the name now, and this text has none.
            ("renamed-over", |a| rename(&a.join("one"), &a.join("two")).unwrap(), ""),
        ];
        for ((what, does, at), how) in cases.iter().flat_map(|case| EITHER.map(|how| (case, how))) {
            let mut shown = two_open(how, &format!("unsaved-{what}"));
            let tab = shown.state.active_tab_id().unwrap();
            shown.state.apply(Action::Edit { tab, op: EditOp::Insert("typed ".into()) }, &shown.w);
            does(&shown.root.join("a"));
            let path = (!at.is_empty()).then(|| shown.root.join(at));
            let is_kept = |shown: &ShownFolder| {
                shown.state.docs.values().any(|doc| doc.text == "typed two" && doc.path == path && doc.is_dirty())
            };
            let is_seen = |shown: &ShownFolder| match *what {
                "deleted" | "folder-deleted" => shown.state.docs.values().any(|doc| doc.gone),
                "written" | "replaced" => shown.state.conflicts.contains(&shown.root.join("a/two")),
                _ => true,
            };
            shown.until(&format!("kept when {what}"), |shown| is_kept(shown) && is_seen(shown));
            let views = shown.state.win().tabs.len();
            assert_eq!(views, 2, "{what}, {how:?}");
        }
    }

    /// Both open files changed here when one lands on the other: each keeps its
    /// text, the one with a file and the one without, in every view it had.
    #[test]
    fn both_unsaved_texts_outlive_one_file_landing_on_the_other() {
        for how in EITHER {
            let mut shown = two_open(how, "both-unsaved");
            let (one, two) = (shown.state.win().tabs[0].id, shown.state.win().tabs[1].id);
            for (tab, text) in [(one, "mine "), (two, "typed ")] {
                shown.state.apply(Action::Edit { tab, op: EditOp::Insert(text.into()) }, &shown.w);
            }
            shown.state.apply(Action::CloneTab(1), &shown.w);
            let lost = shown.state.views[&two].doc;
            let at = shown.root.join("a/two");
            crate::testing::rename(&shown.root.join("a/one"), &at).unwrap();
            shown.until("parted", |shown| shown.state.docs[lost].path.is_none());
            shown.settle();
            let kept = shown.state.doc_by_path(&at).unwrap();
            assert_eq!(shown.state.views[&one].doc, kept, "{how:?}");
            assert!(shown.state.docs[kept].text == "mine one" && shown.state.docs[kept].edited(), "{how:?}");
            assert_eq!(shown.state.views.values().filter(|view| view.doc == lost).count(), 2, "{how:?}");
            // Back to what its file held, which nothing holds now.
            shown.state.apply(Action::Undo { tab: two }, &shown.w);
            assert!(shown.state.docs[lost].text == "two" && shown.state.docs[lost].is_dirty(), "{how:?}");
            // And it can be given a file again.
            let to = shown.root.join("a/three");
            shown.state.apply(Action::SavedAs { doc: lost, path: to.clone(), close: None }, &shown.w);
            shown.until("saved", |shown| !shown.state.docs[lost].is_dirty());
            assert_eq!(std::fs::read_to_string(&to).unwrap().trim_end(), "two", "{how:?}");
            assert_eq!(std::fs::read_to_string(&at).unwrap(), "one", "{how:?}");
        }
    }

    /// Its name taken by a folder and given back, a file is open again as it is.
    #[test]
    fn a_file_whose_name_a_folder_had_is_followed_again() {
        for how in EITHER {
            let mut shown = two_open(how, "folder-and-back");
            let path = shown.root.join("a/one");
            let doc = shown.state.doc_by_path(&path).unwrap();
            crate::workers::delete::file(&path).unwrap();
            std::fs::create_dir_all(&path).unwrap();
            shown.until("gone", |shown| shown.state.docs[doc].gone);
            shown.settle();
            crate::workers::delete::empty_dir(&path).unwrap();
            std::fs::write(&path, "back").unwrap();
            shown.until("back", |shown| shown.state.docs[doc].text == "back" && !shown.state.docs[doc].gone);
            assert_eq!(shown.state.doc_by_path(&path), Some(doc), "{how:?}");
        }
    }

    /// Every view of a file goes with it, and it is still one buffer.
    #[test]
    fn both_views_of_a_file_others_rename_go_with_it() {
        for how in EITHER {
            let mut shown = two_open(how, "both-views");
            shown.state.apply(Action::CloneTab(1), &shown.w);
            let doc = shown.state.doc_by_path(&shown.root.join("a/two")).unwrap();
            let views = |shown: &ShownFolder| shown.state.views.values().filter(|view| view.doc == doc).count();
            assert_eq!(views(&shown), 2);
            let to = shown.root.join("a/three");
            crate::testing::rename(&shown.root.join("a/two"), &to).unwrap();
            shown.until("renamed", |shown| shown.state.doc_by_path(&to) == Some(doc));
            assert_eq!((views(&shown), shown.state.docs.len()), (2, 2), "{how:?}");
        }
    }

    /// From one folder of the sidebar to another.
    #[test]
    fn an_open_file_moved_between_roots_is_followed() {
        for how in EITHER {
            let mut shown = two_open(how, "roots");
            let other = crate::testing::temp_path("other-root");
            std::fs::create_dir_all(&other).unwrap();
            shown.state.apply(shown_root(other.clone()), &shown.w);
            shown.until("shown", |shown| shown.state.tree_cache.has_listing(&other));
            shown.settle();
            crate::testing::rename(&shown.root.join("a/one"), &other.join("one")).unwrap();
            shown.until("moved", |shown| shown.state.doc_by_path(&other.join("one")).is_some());
            shown.until_rows(&["a", "a/two"]);
        }
    }

    /// Open from a folder the sidebar does not show, a file is followed all the
    /// same: by its folder's watch, or by what file it is where those are known.
    #[test]
    fn an_open_file_in_a_folder_not_shown_is_followed() {
        let mut shown = two_open(Follow::Here, "not-shown");
        let elsewhere = crate::testing::temp_path("elsewhere");
        std::fs::create_dir_all(&elsewhere).unwrap();
        std::fs::write(elsewhere.join("file"), "text").unwrap();
        shown.state.apply(Action::OpenPath(elsewhere.join("file")), &shown.w);
        shown.until("opened", |shown| shown.state.doc_by_path(&elsewhere.join("file")).is_some());
        shown.settle();
        crate::testing::rename(&elsewhere.join("file"), &elsewhere.join("renamed")).unwrap();
        shown.until("renamed", |shown| shown.state.doc_by_path(&elsewhere.join("renamed")).is_some());
        shown.settle();
        std::fs::write(elsewhere.join("renamed"), "written").unwrap();
        shown.until("read again", |shown| shown.state.docs.values().any(|doc| doc.text == "written"));
    }

    /// What is seen of a save made here is that save: nothing is asked, and
    /// nothing is read over what can still be undone.
    #[test]
    fn a_save_made_here_is_not_a_change_by_another() {
        for how in EITHER {
            let mut shown = two_open(how, "own-save");
            let tab = shown.state.active_tab_id().unwrap();
            shown.state.apply(Action::Edit { tab, op: EditOp::Insert("typed ".into()) }, &shown.w);
            shown.state.apply(Action::Save { format: false }, &shown.w);
            shown.until("saved", |shown| shown.state.docs.values().all(|doc| !doc.is_dirty()));
            shown.state.apply(Action::Edit { tab, op: EditOp::Insert("more ".into()) }, &shown.w);
            // Heard of only after the save.
            std::fs::create_dir_all(shown.root.join("b")).unwrap();
            shown.until_rows(&["a", "a/one", "a/two", "b"]);
            assert!(shown.state.conflicts.is_empty() && shown.state.win().dialog.is_none(), "{how:?}");
            // What was typed, the line ending the save put in, what was typed.
            for _ in 0..3 {
                shown.state.apply(Action::Undo { tab }, &shown.w);
            }
            let texts: Vec<_> = shown.state.docs.values().map(|doc| doc.text.to_string()).collect();
            assert!(texts.iter().any(|text| text == "two"), "{how:?}: {texts:?}");
        }
    }

    /// A branch switched in a terminal is on the status line.
    #[test]
    fn a_branch_switched_by_others_is_seen() {
        for how in EITHER {
            let Some(root) = a_repository(&format!("switched-{how:?}")) else { return };
            let mut shown = ShownFolder::followed(how, "branch", &[]);
            shown.state.apply(Action::OpenPath(root.join("a.txt")), &shown.w);
            let is_on = |shown: &ShownFolder, branch: &str| shown.state.docs.values().any(|doc| doc.git_branch.as_deref() == Some(branch));
            shown.until("a branch", |shown| shown.state.docs.values().any(|doc| doc.git_branch.is_some()));
            shown.settle();
            let done = std::process::Command::new("git").args(["checkout", "-q", "-b", "another"]).current_dir(&root).status().unwrap();
            assert!(done.success());
            shown.until("switched", |shown| is_on(shown, "another"));
        }
    }

    /// A buffer that moved claims its new name, which reads nothing: what the
    /// file holds by then may not be what the buffer does.
    #[test]
    fn a_buffer_that_moved_does_not_take_the_mark_of_a_text_it_never_read() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let path = crate::testing::temp_path("moved-mark");
        let load = |text: &str, mark| Action::FileLoaded { path: path.clone(), text: ropey::Rope::from_str(text), disk: Some(mark) };
        state.apply(load("old", 1), &w);
        state.apply(load("new", 2), &w);
        let doc = state.doc_by_path(&path).and_then(|id| state.docs.get(id)).unwrap();
        assert_eq!((doc.text.to_string().as_str(), doc.known()), ("old", Some(1)));
    }

    /// A folder renamed while open is followed under its new name.
    #[test]
    fn a_renamed_folder_is_still_followed() {
        for how in EITHER {
            let mut shown = ShownFolder::followed(how, "tree-renamed", &["a/b/c"]);
            shown.toggle("a");
            shown.toggle("a/b");
            shown.until_rows(&["a", "a/b", "a/b/c"]);
            crate::testing::rename(&shown.root.join("a"), &shown.root.join("z")).unwrap();
            shown.until_rows(&["z", "z/b", "z/b/c"]);
            crate::workers::delete::dir_all(&shown.root.join("z/b/c")).unwrap();
            shown.until_rows(&["z", "z/b"]);
        }
    }

    /// A root keeps its row whatever becomes of it on the disk, open or shut,
    /// and is followed again once it is back: deleted, moved away, taken with the
    /// folder that held it, or not there to begin with.
    #[test]
    fn a_missing_root_keeps_its_row_and_comes_back() {
        for (follow, shut) in EITHER.into_iter().flat_map(|follow| [(follow, false), (follow, true)]) {
            for how in ["deleted", "moved", "held", "never"] {
                let mut shown = ShownFolder::followed(follow, &format!("tree-root-{how}-{shut}"), &[]);
                let outer = shown.root.clone();
                shown.state.apply(Action::RemoveTreeRoot(outer.clone()), &shown.w);
                // The rows are read under the root the test is about.
                shown.root = outer.join("held/root");
                if how != "never" {
                    std::fs::create_dir_all(shown.root.join("a/b")).unwrap();
                }
                shown.state.apply(shown_root(shown.root.clone()), &shown.w);
                let until_missing = |shown: &mut ShownFolder, wanted: bool| {
                    shown.until(&format!("missing = {wanted}, {how}, shut {shut}, {follow:?}"), |shown| {
                        shown.state.tree_cache.listing(&shown.root).map(|listing| listing.is_missing()) == Some(wanted)
                    });
                };
                until_missing(&mut shown, how == "never");
                if how != "never" {
                    shown.toggle("a");
                    shown.until_rows(&["a", "a/b"]);
                }
                if shut {
                    shown.toggle("");
                }
                match how {
                    "deleted" => crate::workers::delete::dir_all(&shown.root).unwrap(),
                    "moved" => crate::testing::rename(&shown.root, &outer.join("trash")).unwrap(),
                    "held" => crate::workers::delete::dir_all(&outer.join("held")).unwrap(),
                    _ => {}
                }
                until_missing(&mut shown, true);
                assert_eq!(shown.state.tree().roots(), [shown.root.clone()], "{how}");

                std::fs::create_dir_all(shown.root.join("a/new")).unwrap();
                until_missing(&mut shown, false);
                assert!(shown.state.watching[&WatchScope::Missing].0.is_empty(), "{how}: still watching above it");
                if shut {
                    shown.toggle("");
                }
                let rows: &[&str] = if how == "never" { &["a"] } else { &["a", "a/new"] };
                shown.until_rows(rows);
                // And what happens in it from here on is seen.
                std::fs::create_dir(shown.root.join("z")).unwrap();
                shown.until_rows(&[rows, &["z"]].concat());
            }
        }
    }

    /// A folder on a disk that was not there when the editor started: its row
    /// is there, the next session has it, and plugging it in fills it.
    #[test]
    fn a_session_opened_without_its_disk_has_it_when_it_is_back() {
        let mut shown = ShownFolder::followed(EITHER[0], "session-unplugged", &[]);
        let outer = shown.root.clone();
        shown.state.apply(Action::RemoveTreeRoot(outer.clone()), &shown.w);
        shown.root = outer.join("disk/orchard");
        let session = Session {
            tree_roots: vec![shown.root.clone()],
            open: vec![(shown.root.clone(), shown.root.clone()), (shown.root.clone(), shown.root.join("a"))],
            ..Default::default()
        };
        shown.state.restore_session(session.without_missing(), &shown.w);
        shown.until("missing", |shown| shown.state.tree_cache.listing(&shown.root).is_some_and(|listing| listing.is_missing()));
        let next = shown.state.session();
        assert_eq!(next.tree_roots, [shown.root.clone()]);
        assert_eq!(next.open, [(shown.root.clone(), shown.root.clone()), (shown.root.clone(), shown.root.join("a"))]);

        std::fs::create_dir_all(shown.root.join("a/b")).unwrap();
        shown.until_rows(&["a", "a/b"]);
    }

    /// A folder taken off the list leaves the sidebar of every window, and the
    /// ones still on it, or not on it yet, stay.
    #[test]
    fn a_folder_taken_off_the_list_leaves_the_sidebar() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let [kept, dropped, coming] = ["/kept", "/dropped", "/coming"].map(PathBuf::from);
        for root in [&kept, &dropped, &coming] {
            state.apply(shown_root(root.clone()), &w);
        }
        state.apply(Action::NewWindow, &w);
        let here = state.window;
        assert!(state.windows.iter().all(|win| win.tree.is_root(&dropped)), "the new window has the folders");
        state.apply(Action::FolderRemembered(vec![dropped.clone(), kept.clone()]), &w);
        state.apply(Action::FolderRemembered(vec![dropped.clone(), kept.clone()]), &w);

        let read = |state: &mut AppState, folders: Vec<PathBuf>| {
            state.put_user_read(crate::user::Read::Folders(folders, Vec::new()), &w);
        };
        read(&mut state, vec![kept.clone()]);
        assert_eq!(state.window, here);
        for win in &state.windows {
            assert!(!win.tree.is_root(&dropped));
            assert!(win.tree.is_root(&kept) && win.tree.is_root(&coming));
        }
        read(&mut state, Vec::new());
        assert!(state.windows.iter().all(|win| win.tree.roots() == [coming.clone()]));
    }

    /// The folders a window was showing stop being watched when it closes.
    ///
    /// The watch set is the union of every window's, so a window that has gone
    /// leaves its folders in it: watched for nobody, and — since the sidebar's
    /// folders are watched for their whole contents — letting everything
    /// written in them through to be looked up and dropped.
    #[test]
    fn closing_a_window_takes_its_folders_out_of_the_watch_set() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let mine = crate::testing::temp_root().join("te-win-one");
        let theirs = crate::testing::temp_root().join("te-win-two");
        state.win_mut().tree.add_root(mine.clone(), true);

        state.win_mut().tree.expand(&crate::state::filetree::Place::root(mine.clone()));
        state.sync_tree_watches(&w);

        state.apply(Action::NewWindow, &w);
        let second = state.window;
        state.win_mut().tree.add_root(theirs.clone(), true);

        state.win_mut().tree.expand(&crate::state::filetree::Place::root(theirs.clone()));
        state.sync_tree_watches(&w);
        let watched = |state: &AppState| state.watching[&WatchScope::Tree].0.clone();
        assert!(watched(&state).contains(&theirs));

        state.apply(Action::CloseWindow(second), &w);
        assert!(
            !watched(&state).contains(&theirs),
            "a window that has gone is still watching its folders"
        );
        assert!(watched(&state).contains(&mine), "and the one still open kept its own");
    }

    /// A file changed under unsaved work is asked about where that work is, and
    /// once the user is there: never over another window.
    #[test]
    fn a_question_about_a_buffer_lands_in_the_window_holding_it() {
        let dir = crate::testing::temp_root().join(format!("te-askwin-{}", std::process::id()));
        let _ = crate::workers::delete::dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.txt");
        std::fs::write(&path, "on disk\n").unwrap();
        let path = crate::disk::real(&path).unwrap();

        let (w, rx) = Workers::new();
        let (mut state, _, _) = with_a_file();
        // A second window, and the file with unsaved work is open only there.
        state.apply(Action::NewWindow, &w);
        let windows: Vec<WindowId> = state.windows.iter().map(|win| win.id).collect();
        assert_eq!(windows.len(), 2);
        let doc = state
            .docs
            .insert(Document::new(Some(path.clone()), Rope::from_str("on disk\n")));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("mine".into()) }, &w);
        state.docs[doc].disk = Some(crate::workers::fs::mark("on disk\n"));
        let holder = state.window;

        // The user goes back to the first window, and the file changes.
        state.window = windows[0];
        std::fs::write(&path, "theirs\n").unwrap();
        state.apply(Action::FsChanged(vec![(path.clone(), crate::workers::lsp::Touch::Changed)]), &w);
        assert!(pump(&mut state, &w, &rx, |state| !state.conflicts.is_empty()));
        assert!(!state.ask_about_disk(&w));
        assert!(
            state.windows.iter().all(|win| win.dialog.is_none()),
            "asked while another window is in front"
        );
        assert_eq!(state.window, windows[0], "the focus was moved by a question");
        state.apply(Action::FocusWindow(holder), &w);
        assert!(state.ask_about_disk(&w), "not asked where the work is");
        assert!(state.win().dialog.is_some());

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// A tab the session brings back late leaves the keyboard where it was put
    /// meanwhile; one a person asks for has it.
    #[test]
    fn a_tab_that_comes_back_late_does_not_take_the_keyboard() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let path = crate::testing::temp_root().join("late.txt");
        let found = || Action::PathFound { asked: path.clone(), path: path.clone(), folder: false, elsewhere: false };
        for (asked_again, pane) in [(false, Pane::Sidebar), (true, Pane::Editor)] {
            state.win_mut().pending_order = vec![Restored::Path(path.clone())];
            state.apply(Action::OpenPath(path.clone()), &w);
            state.apply(Action::FocusPane(Pane::Sidebar), &w);
            if asked_again {
                state.apply(Action::OpenPath(path.clone()), &w);
            }
            state.apply(found(), &w);
            assert_eq!(state.win().pane, pane, "asked again: {asked_again}");
            state.abandon_open(&path);
        }
    }

    /// A buffer put back from the session with unsaved work in it learns what
    /// its file holds, without reading it into the buffer.
    ///
    /// Otherwise "has this file changed since?" has no answer for exactly the
    /// buffers where the question matters most, and the first thing to ask —
    /// a watcher event, or the editor noticing it lost track — is answered with
    /// a modal about a change nobody made.
    #[test]
    fn a_restored_buffer_learns_what_its_file_holds() {
        let dir = crate::testing::temp_root().join(format!("te-restored-{}", std::process::id()));
        let _ = crate::workers::delete::dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("a.txt");
        std::fs::write(&path, "on disk\n").unwrap();
        let path = crate::disk::real(&path).unwrap();

        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        // What the session restore does: the buffer is the text that was never
        // saved, and the disk is not read into it.
        state.restoring.insert(path.clone(), Unsaved { text: "mine, unsaved\n".into(), disk: None });
        state.apply(Action::PathFound { asked: path.clone(), path: path.clone(), folder: false, elsewhere: false }, &w);
        assert!(
            pump(&mut state, &w, &rx, |state| {
                state
                    .doc_by_path(&path)
                    .is_some_and(|id| state.docs[id].disk.is_some())
            }),
            "the buffer has no idea what its file holds"
        );

        let doc = state.doc_by_path(&path).expect("the buffer was restored");
        assert_eq!(state.docs[doc].text.to_string(), "mine, unsaved\n");
        assert!(state.docs[doc].is_dirty(), "restored work is unsaved work");
        assert_eq!(state.docs[doc].disk, Some(crate::workers::fs::mark("on disk\n")));

        // So losing track asks nothing about it: the file is what it was.
        state.apply(Action::FsLostTrack, &w);
        let mut asked = false;
        while let Ok(action) = rx.recv_timeout(std::time::Duration::from_millis(300)) {
            asked |= matches!(&action, Action::FileDiffers { path: at, .. } if *at == path);
            state.apply(action, &w);
        }
        assert!(!asked, "asked about a file that is exactly what it was");
        assert!(state.win().dialog.is_none());

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// A file another process holds is not opened here, and the text the
    /// session kept for it is still nowhere else.
    #[test]
    fn unsaved_text_of_a_file_held_elsewhere_comes_back_as_a_buffer() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let path = PathBuf::from("/p/a.txt");
        let window = state.window;
        state.opening.insert(path.clone(), vec![window]);
        state.restoring.insert(path.clone(), Unsaved { text: "mine, unsaved\n".into(), disk: None });
        state.apply(Action::PathClaimed { path: path.clone(), elsewhere: true }, &w);

        assert!(state.doc_by_path(&path).is_none(), "that file is the other process's");
        assert!(state.restoring.is_empty() && state.opening.is_empty());
        let view = state.win().active_tab_id().expect("a tab holds the text");
        let doc = &state.docs[state.views[&view].doc];
        assert_eq!(doc.text.to_string(), "mine, unsaved\n");
        assert!(doc.path.is_none() && doc.is_dirty());
    }

    /// The note Paste And Indent leaves is spent by the next edit, whatever it
    /// turns out to be.
    ///
    /// The command cannot carry anything to the paste it asks for: the
    /// clipboard is egui's, answers a frame or more later, and what comes back
    /// is an ordinary paste event. So the view is marked and the mark is read
    /// where every edit passes — and taken there too, or an empty clipboard
    /// would leave it sitting and lay out a paste made minutes later.
    #[test]
    fn the_note_paste_and_indent_leaves_outlives_nothing() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        // The note is what is under test, so the preference is left where it
        // is: Ctrl+V pastes plain, and what lays this one out is the note.
        assert!(!state.settings().paste_indents);
        let doc = state
            .docs
            .insert(Document::new(None, Rope::from_str("\n")));
        state.docs[doc].syntax_rules = Some(std::sync::Arc::new(c_rules()));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();

        state.paste_indent = Some((tab, true));
        state.apply(
            Action::Edit { tab, op: EditOp::Paste("void f() {\ng();\n}".into()) },
            &w,
        );
        assert_eq!(
            state.docs[doc].text.to_string(),
            "void f() {\n    g();\n}\n",
            "the paste the note was left for was not laid out"
        );
        assert_eq!(state.paste_indent, None, "the note outlived the paste");

        // An edit that is not the paste spends it just the same: the clipboard
        // may have had nothing on it, and the next Ctrl+V is not this command.
        state.paste_indent = Some((tab, true));
        state.apply(Action::Edit { tab, op: EditOp::Insert("x".into()) }, &w);
        assert_eq!(state.paste_indent, None);
        state.apply(
            Action::Edit { tab, op: EditOp::Paste("void f() {\ng();\n}".into()) },
            &w,
        );
        assert!(
            state.docs[doc].text.to_string().contains("void f() {\ng();\n}"),
            "an ordinary paste was laid out by a note left for an earlier one"
        );
    }

    /// A write of ours is recognised by what is in the file, not by a clock.
    ///
    /// A buffer going to disk is settled by the save itself: while the write is
    /// in flight nothing reads that path, and the reply says what it holds.
    /// Everything else is decided by reading and comparing — which is what a
    /// two-second window could never do: a notification delivered late made the
    /// editor read its own write back over the user, and a hand edit landing
    /// inside the window was swallowed as if it had been ours.
    #[test]
    fn a_write_of_ours_is_recognised_by_what_is_in_the_file() {
        let dir = crate::testing::temp_root().join(format!("te-selfwrite-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("notes.txt");
        std::fs::write(&path, "on disk\n").unwrap();
        let path = crate::disk::real(&path).unwrap();

        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state
            .docs
            .insert(Document::new(Some(path.clone()), Rope::from_str("on disk\n")));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("mine".into()) }, &w);

        // A save of this buffer, still in flight: the file is being written by
        // us, and reading it now would answer about neither version.
        state.saving.insert(0, Saving { path: path.clone(), state: state.docs[doc].history.state(), text: Rope::new(), encoding: None, is_left: false, strays: Vec::new() });
        state.apply(Action::FsChanged(vec![(path.clone(), crate::workers::lsp::Touch::Changed)]), &w);
        assert!(quiet(&rx, &path), "a write of ours still in flight was read back");
        assert!(state.win().dialog.is_none(), "our own save is not news");
        state.saving.remove(&0);

        // What the editor writes for itself says what it wrote, so the
        // notification that follows finds the mark waiting for it rather than a
        // stopwatch that may already have run out.
        let ours = "{\"enabled\": false}\n";
        state.apply(
            Action::UserFileWritten { path: path.clone(), mark: crate::workers::fs::mark(ours) },
            &w,
        );
        assert_eq!(
            state.user_marks.get(&path).copied(),
            Some(crate::workers::fs::mark(ours)),
            "the editor does not know what it wrote"
        );

        // And a change somebody else made is a change, however soon after ours:
        // the tab has unsaved work in it, so it is asked about.
        std::fs::write(&path, "theirs\n").unwrap();
        state.apply(Action::FsChanged(vec![(path.clone(), crate::workers::lsp::Touch::Changed)]), &w);
        assert!(
            pump(&mut state, &w, &rx, |state| state.win().dialog.is_some()),
            "the file changed under the tab, unsaved work is at stake"
        );

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// Ordinary editing, taken all the way back and all the way forward
    /// again. A session's worth of the everyday operations — a word typed, a
    /// newline, a run of backspaces, a paste, an indent, a line duplicated, a
    /// forward delete, an edit at three carets — each of which is one step,
    /// then Ctrl+Z until there is nothing left and Ctrl+Y until there is
    /// nothing more.
    ///
    /// Every text the buffer passed through on the way out has to be the text
    /// it passes through on the way back, in reverse, and again on the way
    /// forward. Nothing in this file is about keeping histories across tabs or
    /// restarts; it is here because all of that machinery — the states, the
    /// weights, the runs, the ownership — sits underneath the two keys people
    /// actually press, and this is what says those two keys still work.
    #[test]
    fn everyday_editing_goes_all_the_way_back_and_all_the_way_forward() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let text = |state: &AppState| state.docs[doc].text.to_string();
        assert!(!state.docs[doc].is_dirty(), "as opened");

        // Each of these is one step: a run of the same kind of keystroke, or
        // an operation that is one action on its own.
        let steps: Vec<Vec<EditOp>> = vec![
            "hello".chars().map(|c| EditOp::Insert(c.to_string())).collect(),
            vec![EditOp::Newline],
            "world".chars().map(|c| EditOp::Insert(c.to_string())).collect(),
            vec![EditOp::Backspace, EditOp::Backspace, EditOp::Backspace],
            vec![EditOp::Paste("// pasted\n".into())],
            vec![EditOp::Indent],
            vec![EditOp::DuplicateLines],
            vec![EditOp::Delete],
            vec![EditOp::Outdent],
            vec![EditOp::ToggleComment],
        ];
        let mut passed = vec![text(&state)];
        for (n, ops) in steps.iter().enumerate() {
            for op in ops {
                state.apply(Action::Edit { tab, op: op.clone() }, &w);
            }
            assert_eq!(
                state.docs[doc].history.steps().len(),
                n + 1,
                "step {n} is one step: {:?}",
                ops.first()
            );
            passed.push(text(&state));
        }

        // An edit at three carets, which is one step like any other.
        let end = state.docs[doc].len_chars();
        let lines: Vec<usize> = (0..3)
            .map(|line| state.docs[doc].text.line_to_char(line))
            .collect();
        state.views.get_mut(&tab).unwrap().set_carets(
            lines
                .iter()
                .map(|at| Caret { cursor: *at, anchor: *at, goal_col: None, primary: *at == end })
                .collect(),
        );
        state.apply(Action::Edit { tab, op: EditOp::Insert("@".into()) }, &w);
        assert_eq!(state.docs[doc].history.steps().len(), steps.len() + 1);
        passed.push(text(&state));
        assert!(state.docs[doc].is_dirty());

        // All the way back, through every text it passed through.
        for want in passed.iter().rev().skip(1) {
            state.apply(Action::Undo { tab }, &w);
            assert_eq!(&text(&state), want, "on the way back");
        }
        assert!(
            state.docs[doc].history.steps().is_empty(),
            "and there is nothing left behind the caret"
        );
        assert!(!state.docs[doc].is_dirty(), "back at what the file holds");

        // One more press does nothing at all, and does not lose the way
        // forward.
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(&text(&state), &passed[0]);

        // And all the way forward again.
        for want in passed.iter().skip(1) {
            state.apply(Action::Redo { tab }, &w);
            assert_eq!(&text(&state), want, "on the way forward");
        }
        assert!(state.docs[doc].is_dirty());
        state.apply(Action::Redo { tab }, &w);
        assert_eq!(&text(&state), passed.last().unwrap(), "nothing more to redo");
    }

    /// A word typed is one undo, not one undo per letter. Moving the caret in
    /// the middle of it ends the run, so typing here and then over there is two
    /// things to take back, in the order they were done.
    #[test]
    fn a_run_of_typing_is_one_thing_to_undo() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        let text = |state: &AppState| state.docs.get(doc).unwrap().text.to_string();

        for c in "hello".chars() {
            state.apply(
                Action::Edit { tab, op: EditOp::Insert(c.to_string()) },
                &w,
            );
        }
        assert_eq!(text(&state), "hello");
        assert_eq!(state.docs.get(doc).unwrap().history.steps().len(), 1, "one run, one undo");

        // Enter is one action of its own, and ends the run.
        state.apply(Action::Edit { tab, op: EditOp::Newline }, &w);
        for c in "there".chars() {
            state.apply(
                Action::Edit { tab, op: EditOp::Insert(c.to_string()) },
                &w,
            );
        }
        assert_eq!(text(&state), "hello\nthere");
        assert_eq!(state.docs.get(doc).unwrap().history.steps().len(), 3);

        state.apply(Action::Undo { tab }, &w);
        assert_eq!(text(&state), "hello\n");
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(text(&state), "hello");
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(text(&state), "");
    }

    /// A restart is not a reason to lose what you could have taken back. The
    /// first Ctrl+Z in a tab whose stack is empty asks the worker for the file
    /// of histories, and *is* the undo that happens when it lands.
    #[test]
    fn undo_survives_a_restart() {
        let (w, _rx) = Workers::new();
        let dir = crate::testing::temp_root().join("murci-undo-restart");
        let _ = std::fs::create_dir_all(&dir);
        let dir = crate::disk::real(&dir).unwrap();
        let path = dir.join("a.rs");
        std::fs::write(&path, "hello\n").unwrap();

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: None },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste(" world".into()) }, &w);
        let doc = state.view(tab).unwrap().doc;
        assert_eq!(state.docs[doc].text.to_string(), " worldhello\n");

        // What the editor would write on the way out, through its own file.
        let store = state.undo_histories().expect("something was edited");
        let store = crate::user::undo::decode(&store.encode());
        // An unsaved buffer's history needs no file to agree with it: its text
        // came back out of the session file, so nothing on disk is asked.
        assert!(store.get(&path).is_some());

        // A new run, the tab back with the text the session file carried —
        // which is unsaved from the first frame, the way `RestoreBuffer`
        // leaves it.
        let mut back = AppState::default();
        back.apply(
            Action::FileLoaded { path: path.clone(), text: " worldhello\n".into(), disk: None },
            &w,
        );
        let tab = back.active_tab_id().unwrap();
        let doc = back.view(tab).unwrap().doc;
        back.docs[doc].history.never_saved();
        assert!(back.docs[doc].history.is_empty(), "nothing has been typed in it yet");

        // The keystroke asks, and does nothing until the answer comes.
        back.apply(Action::Undo { tab }, &w);
        assert!(back.undo_asked);
        assert_eq!(back.docs[doc].text.to_string(), " worldhello\n");

        back.apply(Action::UndoHistoryLoaded(Box::new(store)), &w);
        assert_eq!(
            back.docs[doc].text.to_string(),
            "hello\n",
            "the keystroke that asked is the one that happened"
        );
        // And forward again, because the redo stack came back with it.
        back.apply(Action::Redo { tab }, &w);
        assert_eq!(back.docs[doc].text.to_string(), " worldhello\n");

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// Colours kept from the last run are drawn only over the text and the set
    /// they were made from, whichever of the file and the set arrives first,
    /// and the colourer's answer still replaces them.
    #[test]
    fn kept_colours_are_drawn_only_over_what_they_were_made_from() {
        use crate::user::highlights::{Saved, Store};
        let (w, _rx) = Workers::new();
        let dir = crate::testing::temp_root().join("murci-kept-colours");
        let _ = std::fs::create_dir_all(&dir);
        let dir = crate::disk::real(&dir).unwrap();
        let (same, edited, rebuilt) = (dir.join("same.rs"), dir.join("edited.rs"), dir.join("rebuilt.rs"));
        let map = || crate::syntax::HighlightMap {
            first: 0,
            lines: vec![vec![crate::syntax::Span { start: 0, end: 2, scope: 0 }].into_boxed_slice()],
            stacks: vec![vec![syntect::parsing::Scope::new("source.rust").unwrap()].into_boxed_slice()],
            ..crate::syntax::HighlightMap::default()
        };
        let saved = |mark| Saved {
            mark,
            syntaxes: 5,
            choice: None,
            color_scopes: AppState::default().color_scopes(),
            embeds: crate::user::settings::Settings::default().embeds(),
            swatches: Vec::new(),
            map: map(),
        };
        let mut store = Store::default();
        store.insert(same.clone(), saved(11));
        store.insert(edited.clone(), saved(99));
        store.insert(rebuilt.clone(), saved(11));

        let mut state = AppState::default();
        state.apply(Action::RestoreHighlights(Box::new(store)), &w);
        let load = |state: &mut AppState, path: &PathBuf| {
            state.apply(Action::FileLoaded { path: path.clone(), text: "fn x\n".into(), disk: Some(11) }, &w);
            state.doc_by_path(path).unwrap()
        };

        let doc = load(&mut state, &same);
        assert!(state.docs[doc].highlights.get().is_none(), "nothing drawn before the set is known");
        state.apply(Action::SyntaxesListed { names: Vec::new(), identity: Some(5), warnings: Vec::new() }, &w);
        let version = state.docs[doc].version;
        assert!(state.docs[doc].highlights.get().is_some(), "the file that waited for the set");
        assert!(!state.docs[doc].highlights.is_stale(version), "exact for this text");
        assert!(!state.docs[doc].colourer_answered(), "and the colourer is still asked");
        let kept = |state: &AppState| crate::user::highlights::decode(&state.highlights_to_write().unwrap()).paths().to_vec();
        assert_eq!(kept(&state), std::slice::from_ref(&same), "kept again if it has not answered by exit");

        let other = load(&mut state, &edited);
        assert!(state.docs[other].highlights.get().is_none(), "the file changed since");

        state.apply(Action::SyntaxesListed { names: Vec::new(), identity: Some(6), warnings: Vec::new() }, &w);
        let other = load(&mut state, &rebuilt);
        assert!(state.docs[other].highlights.get().is_none(), "another set made them");

        // Named ahead of its walk: the colours on screen stay, and the frame
        // stops asking.
        state.apply(
            Action::SyntaxNamed {
                doc,
                syntax: "Rust".into(),
                rules: std::sync::Arc::new(crate::syntax::SyntaxRules::default()),
                walking: true,
            },
            &w,
        );
        assert!(state.docs[doc].colourer_answered());
        assert!(state.docs[doc].highlights.get().is_some_and(|m| m.lines.len() == 1));
        state.apply(
            Action::Highlights { doc, version, syntax: Some("Rust".into()), rules: None, map: map(), done: true },
            &w,
        );
        assert!(!state.docs[doc].highlights.is_stale(version), "the colourer's answer replaces them");
        assert_eq!(kept(&state), [same], "only an answer about the file's own text is kept");
    }

    /// A kept swatch says what the text under it says, read again on adoption.
    #[test]
    fn kept_swatches_are_read_back_out_of_the_text() {
        use crate::user::highlights::{Saved, Store};
        let (w, _rx) = Workers::new();
        let path = crate::testing::temp_root().join("murci-kept-swatches.css");
        let mut state = AppState::default();
        state.settings_mut().color_preview = true;
        let mut store = Store::default();
        store.insert(
            path.clone(),
            Saved {
                mark: 11,
                syntaxes: 5,
                choice: None,
                color_scopes: state.color_scopes(),
                embeds: crate::user::settings::Settings::default().embeds(),
                swatches: vec![(0, 3, 10), (7, 0, 4)],
                map: crate::syntax::HighlightMap {
                    lines: vec![Box::default()],
                    ..crate::syntax::HighlightMap::default()
                },
            },
        );
        state.apply(Action::RestoreHighlights(Box::new(store)), &w);
        state.apply(Action::SyntaxesListed { names: Vec::new(), identity: Some(5), warnings: Vec::new() }, &w);
        state.apply(Action::FileLoaded { path: path.clone(), text: "a: #ff0000;\n".into(), disk: Some(11) }, &w);
        let doc = state.doc_by_path(&path).unwrap();
        let colors = &state.docs[doc].highlights.get().unwrap().colors;
        assert_eq!(colors.len(), 1, "a swatch past the end of the file is dropped");
        assert_eq!((colors[0].start, colors[0].end, colors[0].value.rgba), (3, 10, [255, 0, 0, 255]));
    }

    /// Two tabs, two files, one read of `undo.bin`. The keystroke that asked
    /// for it is not the only one waiting on it: a press in another tab is a
    /// different request about a different file, and it used to be dropped on
    /// the floor when the first one displaced it.
    #[test]
    fn every_tab_waiting_on_the_read_gets_its_keystroke() {
        let (w, _rx) = Workers::new();
        let dir = crate::testing::temp_root().join("murci-undo-two-tabs");
        let _ = std::fs::create_dir_all(&dir);
        let dir = crate::disk::real(&dir).unwrap();
        let (one, two) = (dir.join("one.rs"), dir.join("two.rs"));

        let mut state = AppState::default();
        let mut store = crate::user::undo::Store::default();
        for path in [&one, &two] {
            state.apply(
                Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
                &w,
            );
            store.insert(
                path.clone(),
                crate::user::undo::Entry {
                    stamp: crate::user::undo::Stamp::of(6, false, Some(11)),
                    undo: vec![crate::state::history::Transaction::new(
                        crate::state::history::Carets::Anyones(vec![Caret::at(0)], vec![Caret::at(5)]),
                        vec![crate::state::document::Edit {
                            start: 0,
                            removed: String::new(),
                            inserted: "hello".into(),
                        }],
                    )],
                    redo: Vec::new(),
                },
            );
        }
        let first = state.win().tabs[0].id;
        let second = state.win().tabs[1].id;

        // Both press Ctrl+Z before the file has been read. Neither happens
        // yet, and the file is asked for once.
        state.apply(Action::Undo { tab: first }, &w);
        state.apply(Action::Undo { tab: second }, &w);
        assert!(state.undo_asked);
        assert_eq!(state.undo_pending.len(), 2);
        // And an impatient second press in a tab already waiting is the same
        // request, not another one.
        state.apply(Action::Undo { tab: first }, &w);
        assert_eq!(state.undo_pending.len(), 2, "one per view");

        state.apply(Action::UndoHistoryLoaded(Box::new(store)), &w);
        for tab in [first, second] {
            let doc = state.view(tab).unwrap().doc;
            assert_eq!(
                state.docs[doc].text.to_string(),
                "\n",
                "the keystroke that asked is the keystroke that happened"
            );
        }

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// The history is only ever replayed into the text it was recorded
    /// against. A buffer that is not that text keeps its empty stack rather
    /// than having splices at absolute offsets run into it.
    #[test]
    fn a_history_is_not_replayed_into_different_text() {
        let (w, _rx) = Workers::new();
        let path = crate::testing::temp_root().join("murci-undo-mismatch.rs");

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: None },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste(" world".into()) }, &w);
        let store = state.undo_histories().unwrap();

        // The same file, but somebody else's text in it: a different length is
        // enough to know this is not the buffer those offsets describe.
        let mut back = AppState::default();
        back.apply(
            Action::FileLoaded {
                path: path.clone(),
                text: "something else entirely\n".into(),
                disk: None,
            },
            &w,
        );
        let tab = back.active_tab_id().unwrap();
        let doc = back.view(tab).unwrap().doc;
        back.docs[doc].history.never_saved();
        back.apply(Action::Undo { tab }, &w);
        back.apply(Action::UndoHistoryLoaded(Box::new(store)), &w);
        assert!(back.docs[doc].history.is_empty(), "not this buffer's history");
        assert_eq!(back.docs[doc].text.to_string(), "something else entirely\n");
    }

    /// A history no longer dies with the last view of its file. Closing a tab
    /// and opening the file again is a thing people do without thinking of it
    /// as anything, and it used to throw away every step behind the buffer —
    /// while closing the whole editor kept them.
    #[test]
    fn a_closed_tab_leaves_its_history_behind() {
        let (w, _rx) = Workers::new();
        let path = crate::testing::temp_root().join("murci-undo-closed.rs");

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
        // Saved, so closing it asks nothing.
        let doc = state.view(tab).unwrap().doc;
        state.docs[doc].history.mark_saved();
        state.docs[doc].disk = Some(12);
        somewhere_else_to_look(&mut state);
        state.apply(Action::CloseTab(0), &w);
        assert!(state.docs.get(doc).is_none(), "the buffer went with the tab");

        // The same file again. Nothing on disk is asked: the history of a tab
        // closed this session is in hand.
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "xhello\n".into(), disk: Some(12) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        state.apply(Action::Undo { tab }, &w);
        assert!(!state.undo_asked, "answered without touching the disk");
        assert_eq!(
            state.docs[doc].text.to_string(),
            "hello\n",
            "the step behind the tab that was closed"
        );
        state.apply(Action::Redo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "xhello\n");
    }

    /// Taking on a history does not change what the buffer holds, so a buffer
    /// that agreed with its file still does. The states in the history were
    /// named by another run and are renumbered as they arrive; the one the
    /// buffer is in now is the saved one.
    #[test]
    fn adopting_a_history_does_not_make_the_buffer_modified() {
        let (w, _rx) = Workers::new();
        let path = crate::testing::temp_root().join("murci-undo-adopt-clean.rs");

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
        let doc = state.view(tab).unwrap().doc;
        state.docs[doc].history.mark_saved();
        state.docs[doc].disk = Some(12);
        state.apply(Action::CloseTab(0), &w);

        state.apply(
            Action::FileLoaded { path: path.clone(), text: "xhello\n".into(), disk: Some(12) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        assert!(!state.docs[doc].is_dirty(), "just opened");
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "hello\n");
        assert!(state.docs[doc].is_dirty(), "one step back from the file");
        state.apply(Action::Redo { tab }, &w);
        assert!(
            !state.docs[doc].is_dirty(),
            "and forward again is what the file holds"
        );
    }

    /// Typing in a restored tab and taking it back leaves the text exactly as
    /// the tab came back with it — which is what last night's history
    /// describes — so the next Ctrl+Z is the one that goes looking for it.
    ///
    /// It used to be the end of the road. The test was that *both* stacks were
    /// empty, and taking something back fills the other one, so a tab that had
    /// been typed in once never asked for the file at all for the rest of the
    /// session. That is the commonest way of arriving at the keystroke this
    /// whole file exists for: type, think better of it, and then wonder what
    /// you were doing yesterday.
    #[test]
    fn a_tab_typed_in_and_taken_back_still_asks_for_last_night() {
        let (w, _rx) = Workers::new();
        let path = crate::testing::temp_root().join("murci-undo-typed-and-back.rs");

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;

        // Typed in, and taken back. Nothing has asked for the file yet, which
        // is the ordinary state of a session where this is the first Ctrl+Z.
        state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "hello\n");
        assert!(!state.undo_read, "nothing has been read");

        // The next press asks — and does nothing until the answer comes.
        state.apply(Action::Undo { tab }, &w);
        assert!(state.undo_asked, "it went looking");
        assert_eq!(state.docs[doc].text.to_string(), "hello\n");

        let mut store = crate::user::undo::Store::default();
        store.insert(
            path.clone(),
            crate::user::undo::Entry {
                stamp: crate::user::undo::Stamp::of(6, false, Some(11)),
                undo: vec![crate::state::history::Transaction::new(
                    crate::state::history::Carets::Anyones(
                        vec![Caret::at(0)],
                        vec![Caret::at(5)],
                    ),
                    vec![crate::state::document::Edit {
                        start: 0,
                        removed: String::new(),
                        inserted: "hello".into(),
                    }],
                )],
                redo: Vec::new(),
            },
        );
        state.apply(Action::UndoHistoryLoaded(Box::new(store)), &w);
        assert_eq!(
            state.docs[doc].text.to_string(),
            "\n",
            "the keystroke that asked is the one that happened"
        );

        // And this session's own step is still ahead of the caret, above what
        // was taken on — two futures for one past, and the one the user made a
        // minute ago is the one they can still see the point of.
        state.apply(Action::Redo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "hello\n");
        state.apply(Action::Redo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "xhello\n", "the x it typed");
    }

    /// A history is claimed by the first edit as well as by the first Ctrl+Z.
    /// Coming back to a file and typing one character before wondering what
    /// you did yesterday used to cost you yesterday: the guard would refuse
    /// the history from then on, correctly, for a text it no longer described.
    /// The first edit is the last moment the buffer still holds what the
    /// history was recorded against, so that is where it is taken.
    #[test]
    fn typing_before_undoing_does_not_cost_the_history() {
        let (w, _rx) = Workers::new();
        let path = crate::testing::temp_root().join("murci-undo-typed-first.rs");

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        // What last time left for this file, already read.
        let mut store = crate::user::undo::Store::default();
        store.insert(
            path.clone(),
            crate::user::undo::Entry {
                stamp: crate::user::undo::Stamp::of(6, false, Some(11)),
                undo: vec![crate::state::history::Transaction::new(
                    crate::state::history::Carets::Anyones(
                        vec![Caret::at(0)],
                        vec![Caret::at(5)],
                    ),
                    vec![crate::state::document::Edit {
                        start: 0,
                        removed: String::new(),
                        inserted: "hello".into(),
                    }],
                )],
                redo: Vec::new(),
            },
        );
        state.undo_store = store;
        state.undo_read = true;

        // Typed in before anything was undone.
        state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "xhello\n");
        assert!(state.docs[doc].is_dirty());

        // One step back is the character, and the one under it is last
        // night's — the file was never asked about again.
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "hello\n");
        assert!(!state.docs[doc].is_dirty(), "back at what the file holds");
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "\n", "and the step under it");
        assert!(!state.undo_asked, "nothing was read to answer that");

        // And forward through both again.
        state.apply(Action::Redo { tab }, &w);
        state.apply(Action::Redo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "xhello\n");
    }

    /// The same for a tab closed and opened again in one session, which needs
    /// no file at all — the history is in hand, and typing must not throw it
    /// away any more than pressing Ctrl+Z must.
    #[test]
    fn typing_in_a_reopened_tab_does_not_cost_its_history() {
        let (w, _rx) = Workers::new();
        let path = crate::testing::temp_root().join("murci-undo-typed-reopened.rs");

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
        let doc = state.view(tab).unwrap().doc;
        state.docs[doc].history.mark_saved();
        state.docs[doc].disk = Some(12);
        state.apply(Action::CloseTab(0), &w);

        state.apply(
            Action::FileLoaded { path, text: "xhello\n".into(), disk: Some(12) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        // Where the tab was left, which is where it comes back to.
        state.apply(Action::Edit { tab, op: EditOp::Paste("y".into()) }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "xyhello\n");

        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "xhello\n");
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(
            state.docs[doc].text.to_string(),
            "hello\n",
            "what the tab that was closed had done"
        );
        assert!(!state.undo_asked, "and no disk was asked about any of it");
    }

    /// A tab closed and opened again, and then left alone, keeps the history
    /// of the tab that was closed — the buffer in front of the user is what it
    /// describes, so it is what the next run should be given. What is in the
    /// file from last time is a session older and goes underneath, never over
    /// the top.
    #[test]
    fn a_reopened_tab_writes_out_the_history_it_was_closed_with() {
        let (w, _rx) = Workers::new();
        let path = crate::testing::temp_root().join("murci-undo-reopened-exit.rs");

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
        let doc = state.view(tab).unwrap().doc;
        state.docs[doc].history.mark_saved();
        state.docs[doc].disk = Some(12);
        somewhere_else_to_look(&mut state);
        state.apply(Action::CloseTab(0), &w);

        // Opened again and not touched: nothing claimed the entry, and the
        // buffer is still the text it describes.
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "xhello\n".into(), disk: Some(12) },
            &w,
        );
        let doc = state.doc_by_path(&path).unwrap();
        assert!(state.docs[doc].history.is_empty(), "untouched since it came back");

        let out = state.undo_histories().expect("a tab was closed with a history");
        let entry = out.get(&path).expect("kept for the file that is open");
        assert_eq!(
            entry.undo.len(),
            1,
            "the step the tab that was closed had taken"
        );
        assert_eq!(entry.undo[0].edits[0].inserted, "x");
        assert_eq!(entry.stamp.mark, 12, "and it describes the text that is here");
    }

    /// Leaving without pressing Ctrl+Z again must not cost what pressing it
    /// would have found. A tab typed in and taken back holds the text a kept
    /// history describes, so that history is still its past — and what this
    /// run did is a future on top of it, not a replacement for it.
    #[test]
    fn a_tab_typed_in_and_taken_back_keeps_last_nights_history_on_the_way_out() {
        let (w, _rx) = Workers::new();
        let path = crate::testing::temp_root().join("murci-undo-typed-back-exit.rs");

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        // Read already, and holding what last night left for this file.
        let mut store = crate::user::undo::Store::default();
        store.insert(
            path.clone(),
            crate::user::undo::Entry {
                stamp: crate::user::undo::Stamp::of(6, false, Some(11)),
                undo: vec![crate::state::history::Transaction::new(
                    crate::state::history::Carets::Anyones(
                        vec![Caret::at(0)],
                        vec![Caret::at(5)],
                    ),
                    vec![crate::state::document::Edit {
                        start: 0,
                        removed: String::new(),
                        inserted: "hello".into(),
                    }],
                )],
                redo: Vec::new(),
            },
        );
        state.undo_store = store;
        state.undo_read = true;

        // Typed in and taken back, and then the editor is closed without
        // anybody pressing Ctrl+Z again.
        state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc_of(&state, tab)].text.to_string(), "hello\n");

        let out = state.undo_histories().expect("something happened");
        let entry = out.get(&path).expect("kept for this file");
        assert_eq!(
            entry.undo.len(),
            1,
            "last night's step is still behind the caret"
        );
        assert_eq!(entry.undo[0].edits[0].inserted, "hello");
        assert_eq!(
            entry.redo.len(),
            1,
            "and this run's own step is ahead of it"
        );
        assert_eq!(entry.redo[0].edits[0].inserted, "x");
        assert_eq!(entry.stamp.mark, 11, "about the text that is here");
    }

    /// A tab closed with unsaved work in it is the user throwing that text
    /// away, and nothing anywhere holds it afterwards — a closed tab is
    /// remembered as a path, and reopening it re-reads the disk. So its
    /// history describes a text that no longer exists and could never be
    /// handed back; keeping it would hold one of the store's places for
    /// nothing.
    #[test]
    fn a_tab_closed_with_unsaved_work_leaves_no_history() {
        let (w, _rx) = Workers::new();
        let path = crate::testing::temp_root().join("murci-undo-discarded.rs");

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
        let doc = state.view(tab).unwrap().doc;
        assert!(state.docs[doc].is_dirty());

        // Closed and the changes discarded — "Don't Save", which is the
        // dialog's answer, straight to the close it was asking about.
        somewhere_else_to_look(&mut state);
        state.apply(Action::CloseView(tab), &w);
        assert!(state.docs.get(doc).is_none());
        assert!(
            state.undo_store.get(&path).is_none(),
            "a history of text that is nowhere"
        );

        // Saved first, and it is kept — which is the case this is not.
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
        let doc = state.view(tab).unwrap().doc;
        state.docs[doc].history.mark_saved();
        // By view rather than by index: the blank tab the first close left
        // behind is at 0, and this is about the file.
        state.apply(Action::CloseView(tab), &w);
        assert!(state.undo_store.get(&path).is_some());
    }

    /// A view is a view, whichever way it goes. A window closing takes its
    /// tabs out through a different door from a tab closed by hand, and a file
    /// whose last view is in that window must keep its history all the same —
    /// while a file still open in the other window keeps its live one and
    /// leaves nothing behind.
    #[test]
    fn a_window_closing_leaves_the_histories_of_its_last_views() {
        let (w, _rx) = Workers::new();
        let dir = crate::disk::real(crate::testing::temp_root())
            .unwrap()
            .join(format!("te-undo-window-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let (shared, only) = (dir.join("shared.rs"), dir.join("only.rs"));

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: shared.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        // A second window with a view of the same file, and one of its own.
        state.apply(Action::OpenInNewWindow(Some(shared.clone())), &w);
        state.apply(
            Action::FileLoaded { path: only.clone(), text: "hello\n".into(), disk: Some(12) },
            &w,
        );
        assert_eq!(state.windows().len(), 2);
        let second = state.win().id;

        // Both edited, and saved, so both have a history worth keeping.
        for tab in state.win().tabs.iter().map(|t| t.id).collect::<Vec<_>>() {
            state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
            let doc = state.views[&tab].doc;
            state.docs[doc].history.mark_saved();
        }
        let shared_doc = state.doc_by_path(&shared).unwrap();

        state.apply(Action::CloseWindow(second), &w);
        assert_eq!(state.windows().len(), 1);
        // The file only that window held is gone, and its history is here.
        assert!(state.doc_by_path(&only).is_none());
        assert!(
            state.undo_store.get(&only).is_some(),
            "its last view went, so its history is kept"
        );
        // The one the first window is still showing kept its live history and
        // left nothing behind — it never stopped being open.
        assert!(state.docs.contains_key(shared_doc));
        assert!(!state.docs[shared_doc].history.is_empty());
        assert!(state.undo_store.get(&shared).is_none());

        // And the file that was closed gets its steps back when it is opened
        // again, without the disk being asked.
        state.apply(
            Action::FileLoaded { path: only.clone(), text: "xhello\n".into(), disk: Some(12) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        state.apply(Action::Undo { tab }, &w);
        assert!(!state.undo_asked, "answered without touching the disk");
        assert_eq!(state.docs[doc].text.to_string(), "hello\n");

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// And it is guarded the same way a history from last time is: the file
    /// may have been written by something else while no tab held it, and the
    /// mark says so.
    #[test]
    fn a_file_that_changed_while_it_was_closed_does_not_get_its_history_back() {
        let (w, _rx) = Workers::new();
        let path = crate::testing::temp_root().join("murci-undo-closed-changed.rs");

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
        let doc = state.view(tab).unwrap().doc;
        state.docs[doc].history.mark_saved();
        state.docs[doc].disk = Some(12);
        somewhere_else_to_look(&mut state);
        state.apply(Action::CloseTab(0), &w);

        // Something else wrote it while nothing held it — the same length, so
        // only the mark can tell.
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "yellow\n".into(), disk: Some(13) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "yellow\n");
        assert!(state.docs[doc].history.is_empty(), "not this text's history");
    }

    /// A tab closed on the way to the exit is written out with the ones still
    /// open, so it is there on the next run too.
    #[test]
    fn a_closed_tabs_history_is_written_out_with_the_open_ones() {
        let (w, _rx) = Workers::new();
        let closed = crate::testing::temp_root().join("murci-undo-exit-closed.rs");
        let open = crate::testing::temp_root().join("murci-undo-exit-open.rs");

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: closed.clone(), text: "a\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
        let doc = state.view(tab).unwrap().doc;
        state.docs[doc].history.mark_saved();
        state.apply(Action::CloseTab(0), &w);

        state.apply(
            Action::FileLoaded { path: open.clone(), text: "b\n".into(), disk: Some(12) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("y".into()) }, &w);

        let out = state.undo_histories().expect("something was edited");
        let out = crate::user::undo::decode(&out.encode());
        assert!(out.get(&open).is_some(), "the tab that is still open");
        assert!(out.get(&closed).is_some(), "and the one that was closed");
    }

    /// And the case a length cannot catch: the file was written by something
    /// else while the editor was closed — a checkout, a formatter, another
    /// editor — and came back exactly as long as it went. The mark is the hash
    /// of the bytes the buffer and the file agreed on, so it says no, and it
    /// says it for a `u64` comparison and no syscall at all.
    #[test]
    fn a_history_is_refused_when_the_file_changed_under_it() {
        let (w, _rx) = Workers::new();
        let path = crate::testing::temp_root().join("murci-undo-mark.rs");

        // A clean buffer, saved, with a history behind it.
        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
        state.docs[doc].history.mark_saved();
        state.docs[doc].disk = Some(11);
        let store = state.undo_histories().unwrap();
        assert_eq!(store.get(&path).unwrap().stamp.mark, 11);

        // Next run, same path, same length, different bytes.
        let mut back = AppState::default();
        back.apply(
            Action::FileLoaded { path: path.clone(), text: "yellow\n".into(), disk: Some(12) },
            &w,
        );
        let tab = back.active_tab_id().unwrap();
        let doc = back.view(tab).unwrap().doc;
        back.apply(Action::Undo { tab }, &w);
        back.apply(Action::UndoHistoryLoaded(Box::new(store)), &w);
        assert!(back.docs[doc].history.is_empty(), "the file is not the file it was");
        assert_eq!(back.docs[doc].text.to_string(), "yellow\n");
    }

    /// A buffer whose text was replaced under it — a formatter rewriting the
    /// file, or the user reverting when there was nothing to keep — has an
    /// empty stack because the editor emptied it, not because nothing has
    /// happened. It may not be handed a history from last time afterwards,
    /// and the stale one stops being written out.
    ///
    /// The way that happens now is a reload that lands before anybody pressed
    /// Ctrl+Z: the file of histories has not been read yet, so there is
    /// nothing to adopt on the way past, and the answer arriving later is
    /// about the text that has gone.
    #[test]
    fn a_reloaded_buffer_is_not_given_last_times_history() {
        let (w, _rx) = Workers::new();
        let dir = crate::testing::temp_root().join("murci-undo-reload");
        let _ = std::fs::create_dir_all(&dir);
        let dir = crate::disk::real(&dir).unwrap();
        let path = dir.join("a.rs");
        std::fs::write(&path, "hello\n").unwrap();

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;

        // Something outside rewrote it, and the tab followed. Nothing has
        // asked for the histories, so this buffer has nothing to keep.
        std::fs::write(&path, "formatted\n").unwrap();
        state.apply(
            Action::FileReloaded { path: path.clone(), text: "formatted\n".into(), disk: None, compared: None },
            &w,
        );
        assert!(state.docs[doc].replaced);

        // Only now does the file arrive, carrying a history that was this
        // file's a moment ago and is nobody's now.
        let mut store = crate::user::undo::Store::default();
        store.insert(
            path.clone(),
            crate::user::undo::Entry {
                stamp: crate::user::undo::Stamp::of(6, false, Some(11)),
                undo: vec![crate::state::history::Transaction::new(
                    crate::state::history::Carets::Anyones(vec![Caret::at(0)], vec![Caret::at(5)]),
                    vec![crate::state::document::Edit {
                        start: 0,
                        removed: String::new(),
                        inserted: "hello".into(),
                    }],
                )],
                redo: Vec::new(),
            },
        );
        state.apply(Action::Undo { tab }, &w);
        state.apply(Action::UndoHistoryLoaded(Box::new(store)), &w);
        assert_eq!(
            state.docs[doc].text.to_string(),
            "formatted\n",
            "an empty stack the reload emptied is not one to fill from last time"
        );
        // And it is not written back out, so the next run does not have to
        // work out from a stamp that it no longer applies.
        let out = state.undo_histories().expect("the store was read");
        assert!(out.get(&path).is_none());

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// The history kept from last time describes the text that is about to be
    /// replaced, so a reload claims it on the way past and records itself on
    /// top. A file changed by something else on the morning of a restart is
    /// walked back through exactly like one changed an hour into a session.
    #[test]
    fn a_reload_keeps_the_history_kept_from_last_time() {
        let (w, _rx) = Workers::new();
        let dir = crate::testing::temp_root().join("murci-undo-reload-kept");
        let _ = std::fs::create_dir_all(&dir);
        let dir = crate::disk::real(&dir).unwrap();
        let path = dir.join("a.rs");
        std::fs::write(&path, "hello\n").unwrap();

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        // Read already — somebody pressed Ctrl+Z in another tab this session.
        let mut store = crate::user::undo::Store::default();
        store.insert(
            path.clone(),
            crate::user::undo::Entry {
                stamp: crate::user::undo::Stamp::of(6, false, Some(11)),
                undo: vec![crate::state::history::Transaction::new(
                    crate::state::history::Carets::Anyones(vec![Caret::at(0)], vec![Caret::at(5)]),
                    vec![crate::state::document::Edit {
                        start: 0,
                        removed: String::new(),
                        inserted: "hello".into(),
                    }],
                )],
                redo: Vec::new(),
            },
        );
        state.undo_store = store;

        std::fs::write(&path, "formatted\n").unwrap();
        state.apply(
            Action::FileReloaded { path: path.clone(), text: "formatted\n".into(), disk: None, compared: None },
            &w,
        );
        assert!(!state.docs[doc].replaced, "nothing was thrown away");

        // Back through the reload, and then back through last time's step.
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "hello\n");
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "\n", "and the step behind it");
        // Claimed once: the entry is the buffer's now, and cannot be handed
        // to a second buffer at the same path.
        assert!(state.undo_store.get(&path).is_none());

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// The disk moving on is not the buffer moving on. A file changed under an
    /// unsaved buffer is a *question*, and until it is answered the text in
    /// front of the user is still the text last time's history was recorded
    /// against — so asking must not cost it. Answering "keep mine" leaves the
    /// buffer exactly as it was, and Ctrl+Z still walks back through it.
    #[test]
    fn asking_about_a_changed_file_does_not_cost_the_buffer_its_history() {
        let (w, _rx) = Workers::new();
        let dir = crate::testing::temp_root().join("murci-undo-asking");
        let _ = std::fs::create_dir_all(&dir);
        let dir = crate::disk::real(&dir).unwrap();
        let path = dir.join("a.rs");
        std::fs::write(&path, "hello\n").unwrap();

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(1) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        // Unsaved, the way a restored session leaves it: the text came back
        // out of `session.json` and the history is in the file beside it.
        state.docs[doc].history.never_saved();
        let mut store = crate::user::undo::Store::default();
        store.insert(
            path.clone(),
            crate::user::undo::Entry {
                stamp: crate::user::undo::Stamp {
                    chars: 6,
                    dirty: true,
                    ..Default::default()
                },
                undo: vec![crate::state::history::Transaction::new(
                    crate::state::history::Carets::Anyones(vec![Caret::at(0)], vec![Caret::at(5)]),
                    vec![crate::state::document::Edit {
                        start: 0,
                        removed: String::new(),
                        inserted: "hello".into(),
                    }],
                )],
                redo: Vec::new(),
            },
        );
        state.undo_store = store;

        // Something else wrote the file. The buffer is unsaved, so this is a
        // dialog and not a reload.
        state.apply(
            Action::FileDiffers { path: path.clone(), disk: Some(2) },
            &w,
        );
        state.ask_about_disk(&w);
        assert!(state.win().dialog.is_some(), "a question, not a reload");
        assert!(
            state.undo_store.get(&path).is_some(),
            "the question has not been answered yet"
        );

        // Keep mine — the answer Enter and Escape both give — leaves the
        // buffer exactly where it was, and the history is still there to walk
        // back through.
        state.apply(Action::AnswerDialog(1), &w);
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(
            state.docs[doc].text.to_string(),
            "\n",
            "the step behind the buffer survived the question"
        );

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// A save ends the run of typing it went out in the middle of. Type,
    /// Ctrl+S, type on within the same breath: the second run would otherwise
    /// join the first, and the state that was written would stop being a state
    /// at all — one Ctrl+Z would step straight past what is on disk to before
    /// the typing began, and nothing could get back to it.
    #[test]
    fn a_save_ends_the_run_it_went_out_in() {
        let (w, rx) = Workers::new();
        let dir = crate::testing::temp_root().join(format!("te-undo-save-run-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let dir = crate::disk::real(&dir).unwrap();
        let path = dir.join("a.rs");
        std::fs::write(&path, "\n").unwrap();

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded {
                path: path.clone(),
                text: "\n".into(),
                disk: Some(crate::workers::fs::mark("\n")),
            },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;

        // A run of typing, saved part of the way through, and carried on with
        // straight away — well inside the window two keystrokes join in.
        state.apply(Action::Edit { tab, op: EditOp::Insert("a".into()) }, &w);
        // The text as it stands: this is about what a save does to the undo
        // run, and a formatter between the key and the write is a different
        // test (`format_on_save_never_loses_the_save`).
        state.apply(Action::Save { format: false }, &w);
        state.apply(Action::Edit { tab, op: EditOp::Insert("b".into()) }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "ab\n");
        assert_eq!(
            state.docs[doc].history.steps().len(),
            2,
            "the save ended the run the way a pause would"
        );
        assert!(pump(&mut state, &w, &rx, |state| state.saving.is_empty()));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "a\n");
        assert!(state.docs[doc].is_dirty(), "the b is not on disk");

        // And one step back is what was written, exactly.
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "a\n");
        assert!(!state.docs[doc].is_dirty(), "which is what the file holds");

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// A buffer undone back to the text on disk is not modified, and must
    /// stop saying it is. The dot on the tab is a promise that closing it
    /// throws work away, and here it would throw away nothing — and the
    /// question on close is one the user has to answer about a buffer
    /// identical to its file.
    #[test]
    fn undoing_back_to_the_file_stops_claiming_unsaved_work() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        assert!(!state.docs[doc].is_dirty(), "just opened");

        state.apply(Action::Edit { tab, op: EditOp::Paste("// a\n".into()) }, &w);
        assert!(state.docs[doc].is_dirty());
        state.apply(Action::Edit { tab, op: EditOp::Paste("// b\n".into()) }, &w);
        assert!(state.docs[doc].is_dirty());

        state.apply(Action::Undo { tab }, &w);
        assert!(state.docs[doc].is_dirty(), "one step back is still not the file");
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "fn main() {}\n");
        assert!(!state.docs[doc].is_dirty(), "this is what the file holds");

        // And forward again is modified once more.
        state.apply(Action::Redo { tab }, &w);
        assert!(state.docs[doc].is_dirty());
    }

    /// The same height is not the same state. Undoing and then typing
    /// something else leaves a stack exactly as deep as the one that was
    /// saved, with different text in the buffer — which is why a state is
    /// named rather than counted.
    #[test]
    fn a_state_reached_another_way_is_not_the_one_that_was_saved() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.apply(Action::Edit { tab, op: EditOp::Paste("// a\n".into()) }, &w);
        // Saved here.
        state.docs[doc].history.mark_saved();
        assert!(!state.docs[doc].is_dirty());

        state.apply(Action::Undo { tab }, &w);
        assert!(state.docs[doc].is_dirty(), "back before the save");
        state.apply(Action::Edit { tab, op: EditOp::Paste("// something else\n".into()) }, &w);
        assert_eq!(state.docs[doc].history.steps().len(), 1, "as deep as the saved one was");
        assert!(
            state.docs[doc].is_dirty(),
            "the same depth, a different text: this is not what the file holds"
        );
    }

    /// A run of typing that was saved part of the way through. The next
    /// character joins the transaction already on the stack rather than
    /// starting one, so the stack does not grow — and the buffer still has to
    /// know it has moved on.
    #[test]
    fn typing_on_into_a_run_that_was_saved_is_unsaved_work() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.apply(Action::Edit { tab, op: EditOp::Insert("a".into()) }, &w);
        let depth = state.docs[doc].history.steps().len();
        state.docs[doc].history.mark_saved();

        state.apply(Action::Edit { tab, op: EditOp::Insert("b".into()) }, &w);
        assert_eq!(state.docs[doc].history.steps().len(), depth, "it joined the run");
        assert!(state.docs[doc].is_dirty(), "and the file does not hold the b");
    }

    /// A save is a write in flight, and what it writes is the state the buffer
    /// was in when it went out — not whatever it is in when the reply lands.
    /// Typing while it is in the air leaves the buffer modified, and undoing
    /// back to what was written makes it clean.
    ///
    /// Through the real save: the state that is named is captured where the
    /// rope is handed to the worker, and the name comes back on the worker's
    /// reply, so a test that puts it in `saving` by hand proves only that the
    /// model agrees with itself.
    #[test]
    fn a_save_names_the_state_that_went_out() {
        let (w, rx) = Workers::new();
        let dir = crate::testing::temp_root().join(format!("te-undo-save-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let dir = crate::disk::real(&dir).unwrap();
        let path = dir.join("a.rs");
        std::fs::write(&path, "hello\n").unwrap();

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        state.apply(Action::Edit { tab, op: EditOp::Paste("// a\n".into()) }, &w);
        assert!(state.docs[doc].is_dirty());

        // Out it goes, and while it is in the air the user types on. No
        // formatter in front of it: what is being asked here is which text
        // the write took.
        state.apply(Action::Save { format: false }, &w);
        state.apply(Action::Edit { tab, op: EditOp::Paste("// b\n".into()) }, &w);
        assert!(pump(&mut state, &w, &rx, |state| state.saving.is_empty()));

        assert_eq!(
            std::fs::read_to_string(&path).unwrap(),
            "// a\nhello\n",
            "what went out is what the file holds"
        );
        assert!(
            state.docs[doc].is_dirty(),
            "and it is not what the buffer holds now"
        );
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "// a\nhello\n");
        assert!(!state.docs[doc].is_dirty(), "back at what was written");

        // Forward again is unsaved work once more, and this is the state that
        // is written out for the next run.
        state.apply(Action::Redo { tab }, &w);
        assert!(state.docs[doc].is_dirty());
        let out = state.undo_histories().expect("something was edited");
        assert!(out.get(&path).unwrap().stamp.dirty);

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// The whole of it, through the question the user actually answers: a file
    /// changed by something else under unsaved work, the dialog, "Reload", the
    /// worker reading the file — and then one Ctrl+Z, which is the user
    /// deciding they wanted their version after all.
    ///
    /// This is the failure the recorded reload exists for. Answering the
    /// question used to be the one thing in the editor that destroyed the
    /// user's text with no way back at all, and the answer is one keystroke
    /// away from the one that keeps it.
    #[test]
    fn work_lost_to_a_reload_is_one_keystroke_away() {
        let (w, rx) = Workers::new();
        let dir = crate::testing::temp_root().join(format!("te-undo-conflict-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let dir = crate::disk::real(&dir).unwrap();
        let path = dir.join("a.rs");
        std::fs::write(&path, "hello\n").unwrap();

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded {
                path: path.clone(),
                text: "hello\n".into(),
                disk: Some(crate::workers::fs::mark("hello\n")),
            },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        state.apply(Action::Edit { tab, op: EditOp::Paste("// mine\n".into()) }, &w);
        let mine = state.docs[doc].text.to_string();
        assert!(state.docs[doc].is_dirty(), "unsaved work to lose");

        // Something else writes the file, and the watcher's read says so.
        let theirs = "// theirs\nhello\n";
        std::fs::write(&path, theirs).unwrap();
        state.apply(
            Action::FileDiffers {
                path: path.clone(),
                disk: Some(crate::workers::fs::mark(theirs)),
            },
            &w,
        );
        state.ask_about_disk(&w);
        let dialog = state.win().dialog.as_ref().expect("a question about unsaved work");
        assert_eq!(dialog.buttons[0].caption, "Reload");
        assert_eq!(dialog.buttons[dialog.default].caption, "Keep Mine", "and Enter keeps the work, not this");

        // Answered "Reload": the file is read on the worker and lands here.
        state.apply(Action::AnswerDialog(0), &w);
        assert!(pump(&mut state, &w, &rx, |state| state.docs[doc]
            .text
            == theirs));
        assert!(!state.docs[doc].is_dirty(), "the buffer is the file now");

        // And the work that was lost is one keystroke away.
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), mine, "what the user had typed");
        assert!(state.docs[doc].is_dirty(), "which the file does not hold");
        // Forward again to what the file holds, because the step is a step.
        state.apply(Action::Redo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), theirs);
        assert!(!state.docs[doc].is_dirty());

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// A reload with something to lose is recorded, not wiped. Reverting a
    /// buffer, or following a file something else rewrote under unsaved work,
    /// used to be the one way the editor could destroy text with no way back.
    /// It is one splice, so undoing it puts the buffer back byte for byte —
    /// which is exactly the text the steps beneath it were recorded against,
    /// so they still work too.
    #[test]
    fn a_reload_can_be_taken_back() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let path = state.docs[doc].path.clone().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("// a\n".into()) }, &w);
        state.apply(Action::Edit { tab, op: EditOp::Paste("// b\n".into()) }, &w);
        let mine = state.docs[doc].text.to_string();
        assert_eq!(mine, "// a\n// b\nfn main() {}\n");
        assert!(state.docs[doc].is_dirty(), "unsaved work to lose");

        // The file on disk arrives over the top of it.
        state.apply(
            Action::FileReloaded {
                path,
                text: "fn main() {}\n".into(),
                disk: Some(1), compared: None,
            },
            &w,
        );
        let doc_ref = &state.docs[doc];
        assert_eq!(doc_ref.text.to_string(), "fn main() {}\n");
        assert!(!doc_ref.is_dirty(), "it is the file now");
        assert!(!doc_ref.replaced, "nothing was thrown away, so nothing is lost");

        // One Ctrl+Z and the unsaved work is back.
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), mine, "the reload came back");
        // And the steps behind it are steps, in the coordinates they were
        // recorded in — which is the whole reason to record the reload rather
        // than remap them.
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "// a\nfn main() {}\n");
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "fn main() {}\n");

        // And forward again, all the way through the reload.
        for _ in 0..3 {
            state.apply(Action::Redo { tab }, &w);
        }
        assert_eq!(state.docs[doc].text.to_string(), "fn main() {}\n", "the reload, redone");
    }

    /// A view holds carets, plural, and an edit through five of them is one
    /// step. Undo puts the text back at every one of them and puts every one
    /// of them back where it was — selections included, which are what the
    /// user was standing on when they typed over them.
    #[test]
    fn undo_puts_back_every_caret_and_every_selection() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/three-carets.rs")),
            Rope::from_str("aaa\nbbb\nccc\n"),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();

        // A selection, a bare caret, and a selection drawn the other way.
        let carets = vec![
            Caret { cursor: 1, anchor: 3, goal_col: None, primary: false },
            Caret { cursor: 5, anchor: 5, goal_col: None, primary: true },
            Caret { cursor: 11, anchor: 9, goal_col: None, primary: false },
        ];
        state.views.get_mut(&tab).unwrap().set_carets(carets.clone());

        state.apply(Action::Edit { tab, op: EditOp::Insert("X".into()) }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "aX\nbXbb\ncX\n");
        assert_eq!(
            state.docs[doc].history.steps().len(),
            1,
            "one keystroke through three carets is one step"
        );
        let after = state.views[&tab].carets().to_vec();
        assert_eq!(after.len(), 3, "and three carets came out of it");

        state.apply(Action::Undo { tab }, &w);
        assert_eq!(
            state.docs[doc].text.to_string(),
            "aaa\nbbb\nccc\n",
            "every caret's splice was taken back, not the first one"
        );
        let back = state.views[&tab].carets();
        assert_eq!(back.len(), 3);
        assert_eq!(
            back.iter().map(|c| (c.anchor, c.cursor)).collect::<Vec<_>>(),
            vec![(3, 1), (5, 5), (9, 11)],
            "each one where it was, selections and their direction with it"
        );
        assert_eq!(
            back.iter().filter(|c| c.primary).count(),
            1,
            "exactly one is the one the view follows"
        );

        // And forward again is where the edit left them.
        state.apply(Action::Redo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "aX\nbXbb\ncX\n");
        assert_eq!(state.views[&tab].carets(), after.as_slice());
    }

    /// The carets in a transaction are one view's — the view that made the
    /// edit. Handing them to whichever view happens to press Ctrl+Z moved that
    /// view's caret to wherever somebody else was typing, in a split, a second
    /// window or a popup onto the same file.
    #[test]
    fn undoing_someone_elses_edit_leaves_your_own_carets_alone() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.apply(Action::CloneTab(0), &w);
        let other = state.win().tabs[1].id;
        assert_eq!(state.views[&other].doc, doc, "one file, two views");

        // The first view types at the end of the file; the second is reading
        // the top of it.
        let end = state.docs[doc].len_chars();
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret::at(end)]);
        state.views.get_mut(&other).unwrap().set_carets(vec![Caret::at(0)]);
        state.apply(Action::Edit { tab, op: EditOp::Paste("// tail\n".into()) }, &w);
        assert_eq!(state.views[&other].carets()[0].cursor, 0, "nothing moved above it");

        // The second view takes it back. The text goes, and its caret stays
        // where its reader left it.
        state.apply(Action::Undo { tab: other }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "fn main() {}\n");
        assert_eq!(
            state.views[&other].carets()[0].cursor,
            0,
            "the view that undid kept its own caret"
        );
        // And the view that made the edit is where the edit was, because it is
        // followed through the text like any other view of it.
        assert_eq!(state.views[&tab].carets()[0].cursor, end);

        // The view that *did* record it gets its carets back, as always.
        state.apply(Action::Redo { tab }, &w);
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret::at(0)]);
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(
            state.views[&tab].carets()[0].cursor,
            end,
            "back where this view was standing when it typed"
        );
    }

    /// A history read back from `undo.bin` was recorded by a view that no
    /// longer exists, and its carets are the only surviving clue about where
    /// in the file the step was — so they are given to whoever asks, rather
    /// than leaving the caret at the top of the file while the text changes
    /// nine hundred lines below.
    #[test]
    fn a_history_from_last_time_still_puts_the_caret_where_the_step_was() {
        let (w, _rx) = Workers::new();
        let path = crate::testing::temp_root().join("murci-undo-orphan-carets.rs");

        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded { path: path.clone(), text: "hello\n".into(), disk: Some(11) },
            &w,
        );
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        let mut store = crate::user::undo::Store::default();
        store.insert(
            path.clone(),
            crate::user::undo::Entry {
                stamp: crate::user::undo::Stamp::of(6, false, Some(11)),
                undo: vec![crate::state::history::Transaction::new(
                    crate::state::history::Carets::Anyones(vec![Caret::at(3)], vec![Caret::at(5)]),
                    vec![crate::state::document::Edit {
                        start: 0,
                        removed: String::new(),
                        inserted: "hello".into(),
                    }],
                )],
                redo: Vec::new(),
            },
        );
        state.undo_store = store;
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret::at(0)]);

        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "\n");
        assert_eq!(
            state.views[&tab].carets()[0].cursor,
            1,
            "where last time's step started, clamped into what is left of the text"
        );
        state.apply(Action::Redo { tab }, &w);
        assert_eq!(
            state.views[&tab].carets()[0].cursor,
            5,
            "and forward again is where last time left it"
        );
    }

    /// The carets of a reload belong to no view — nobody typed it — so undoing
    /// one must not hand the view that pressed the key some other view's
    /// carets. Every view of the document follows the text on the way back
    /// exactly as it followed it on the way in.
    #[test]
    fn undoing_a_reload_leaves_every_view_its_own_carets() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let path = state.docs[doc].path.clone().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("// a\n".into()) }, &w);

        // A second view of the same buffer, its caret somewhere else.
        state.apply(Action::CloneTab(0), &w);
        let other = state.win().tabs[1].id;
        assert_eq!(state.views[&other].doc, doc, "one file, two views");
        state.views.get_mut(&other).unwrap().set_carets(vec![Caret::at(0)]);
        let at = "// a\nfn ".chars().count();
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret::at(at)]);

        state.apply(
            Action::FileReloaded {
                path,
                text: "fn main() {}\n".into(),
                disk: Some(1), compared: None,
            },
            &w,
        );
        // Undone from the second view: it keeps its own caret, mapped through
        // the splice, and the first view keeps its own.
        state.apply(Action::Undo { tab: other }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "// a\nfn main() {}\n");
        assert_eq!(state.views[&other].carets()[0].cursor, 0, "its own caret, not the other view's");
        assert_eq!(state.views[&tab].carets()[0].cursor, at, "and the other view kept its own");
    }

    /// A file rewritten twice with nothing from the user in between is one
    /// state the user never saw. One Ctrl+Z goes back to the text they last
    /// touched, not to the middle of somebody else's build.
    #[test]
    fn reloads_with_nothing_between_them_are_one_step_back() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let path = state.docs[doc].path.clone().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("// mine\n".into()) }, &w);
        let mine = state.docs[doc].text.to_string();

        for (n, text) in ["fn main() { 1 }\n", "fn main() { 2 }\n"].iter().enumerate() {
            state.apply(
                Action::FileReloaded {
                    path: path.clone(),
                    text: (*text).into(),
                    disk: Some(n as u64 + 1), compared: None,
                },
                &w,
            );
        }
        assert_eq!(state.docs[doc].text.to_string(), "fn main() { 2 }\n");
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(
            state.docs[doc].text.to_string(),
            mine,
            "past both writes, to the text the user last touched"
        );

        // But something the user did between two writes is a boundary, and
        // each side of it is its own step.
        state.apply(Action::Redo { tab }, &w);
        state.apply(Action::Edit { tab, op: EditOp::Paste("// again\n".into()) }, &w);
        let again = state.docs[doc].text.to_string();
        state.apply(
            Action::FileReloaded { path, text: "fn main() { 3 }\n".into(), disk: Some(3), compared: None },
            &w,
        );
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), again, "only the last write");
    }

    /// The cheap case stays cheap. A clean buffer nobody has typed in has no
    /// way back worth keeping, so a file rewritten under it — a build running,
    /// a formatter on save elsewhere — costs one rope and never a growing
    /// stack of copies of the file.
    #[test]
    fn a_reload_with_nothing_to_lose_records_nothing() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let path = state.docs[doc].path.clone().unwrap();
        for n in 0..3 {
            state.apply(
                Action::FileReloaded {
                    path: path.clone(),
                    text: format!("fn main() {{ {n} }}\n").into(),
                    disk: Some(n as u64 + 1),
                    compared: None,
                },
                &w,
            );
            assert!(state.docs[doc].history.is_empty(), "nothing was there to keep");
            assert!(state.docs[doc].replaced, "and the stack is empty because we emptied it");
        }
        assert_eq!(state.docs[doc].text.to_string(), "fn main() { 2 }\n");
    }

    /// A revert of a whole file is the one most worth being able to take
    /// back, and it is not refused for being large. What bounds the copy it
    /// costs is the history's own ceiling, which lets the older steps go and
    /// keeps the newest — and the newest is this one.
    #[test]
    fn a_reload_too_big_to_write_down_can_still_be_taken_back() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let path = state.docs[doc].path.clone().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("// a\n".into()) }, &w);
        let mine = state.docs[doc].text.to_string();

        let huge = "x".repeat(crate::user::undo::MAX_DOC_BYTES * 4);
        state.apply(
            Action::FileReloaded { path, text: huge.as_str().into(), disk: Some(1), compared: None },
            &w,
        );
        assert_eq!(state.docs[doc].text.to_string(), huge);
        assert!(!state.docs[doc].replaced, "nothing was thrown away");

        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), mine, "the revert, taken back");
        // The step behind it did not survive the ceiling — that is what the
        // ceiling is — and the buffer says so rather than claiming to hold
        // what the file holds.
        assert!(state.docs[doc].is_dirty());
    }

    /// A notification is not a change. A file rewritten byte for byte — a
    /// formatter that had nothing to do, a program that saves twice, a touch —
    /// is read like any other, and what makes it nothing is comparing it with
    /// what is already here. Stopping there is what keeps a buffer's undo
    /// history and its colours from being thrown away over and over by
    /// something writing in the background.
    #[test]
    fn a_reload_that_brings_the_same_text_back_costs_the_buffer_nothing() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let path = state.docs[doc].path.clone().unwrap();
        // Something to lose: an edit, so there is a history and a version.
        state.apply(Action::Edit { tab, op: EditOp::Newline }, &w);
        let text = state.docs[doc].text.to_string();
        let version = state.docs[doc].version;
        assert!(!state.docs[doc].history.is_empty());

        state.apply(Action::FileReloaded { path, text: text.into(), disk: None, compared: None }, &w);

        let doc = &state.docs[state.views[&tab].doc];
        assert_eq!(doc.version, version, "the buffer was rewritten with itself");
        assert!(!doc.history.is_empty(), "the undo history went with it");
        assert!(!doc.replaced, "a buffer nothing replaced");
        assert!(!doc.is_dirty(), "it matches the disk now, and says so");
    }

    /// A file rewritten under the tab it is open in must not move the user's
    /// caret. The editor writes its own `settings.json` while it is being read
    /// — Alt+W turns `"word_wrap": false` into `"word_wrap": true`, one
    /// character shorter — and the tab follows the disk, as the sixth rule
    /// says it must. A caret kept at its character *offset* slides along with
    /// that one character, which is the caret moving on its own.
    #[test]
    fn a_rewrite_above_the_caret_leaves_the_caret_in_the_same_place() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let path = state.docs[doc].path.clone().unwrap();
        let before = "{\n  \"word_wrap\": false,\n  \"match_scan_limit\": 20000,\n}\n";
        state.docs[doc].text = Rope::from_str(before);
        // The end of the `match_scan_limit` line, at its last character.
        let at = state.docs[doc].line_range(2).1 - 1;
        let column = at - state.docs[doc].line_range(2).0;
        state.apply(Action::PlaceCursor { tab, pos: at, extend: false }, &w);
        // Scrolled to the line above it, so the view has somewhere to slip to.
        state.apply(Action::ScrollTo { tab, y: 1.0, x: 0.0, follow: false }, &w);

        state.apply(
            Action::FileReloaded { path, text: before.replace("false", "true").into(), disk: None, compared: None },
            &w,
        );

        let cursor = state.views[&tab].cursor();
        let doc = &state.docs[state.views[&tab].doc];
        assert_eq!(doc.text.char_to_line(cursor), 2, "the caret changed lines");
        assert_eq!(
            cursor - doc.line_range(2).0,
            column,
            "the caret slid along the line the rewrite shortened above it"
        );
        assert_eq!(doc.text.char(cursor), ',', "not the character it was left on");
        assert_eq!(state.views[&tab].scroll_y, 1.0, "the view slipped a line");
    }

    /// A session that edited nothing and asked for nothing does not rewrite
    /// the file: there is nothing in it we would not put back.
    #[test]
    fn a_session_that_changed_nothing_writes_nothing() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(
            Action::FileLoaded {
                path: crate::testing::temp_root().join("murci-undo-quiet.rs"),
                text: "hello\n".into(),
                disk: None,
            },
            &w,
        );
        assert!(state.undo_histories().is_none());

        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Insert("x".into()) }, &w);
        assert!(state.undo_histories().is_some(), "and one that did, does");
    }

    /// Backspace is its own run, and does not join the typing it is undoing by
    /// hand — otherwise typing a word and rubbing it out would collapse into
    /// one transaction that does nothing at all.
    #[test]
    fn deleting_is_a_different_run_from_typing() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;

        for c in "abc".chars() {
            state.apply(
                Action::Edit { tab, op: EditOp::Insert(c.to_string()) },
                &w,
            );
        }
        state.apply(Action::Edit { tab, op: EditOp::Backspace }, &w);
        state.apply(Action::Edit { tab, op: EditOp::Backspace }, &w);
        assert_eq!(state.docs.get(doc).unwrap().text.to_string(), "a");
        assert_eq!(state.docs.get(doc).unwrap().history.steps().len(), 2);

        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs.get(doc).unwrap().text.to_string(), "abc");
    }

    /// Moving the caret between two keystrokes means they are two separate
    /// pieces of work, however quickly they followed each other.
    #[test]
    fn moving_the_caret_ends_the_run() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;

        state.apply(Action::Edit { tab, op: EditOp::Paste("one two".into()) }, &w);
        // Back to the front of the line, then type there.
        state
            .views
            .get_mut(&tab)
            .unwrap()
            .set_carets(vec![Caret { anchor: 0, cursor: 0, goal_col: None, primary: true }]);
        state.apply(Action::Edit { tab, op: EditOp::Insert("X".into()) }, &w);
        state.apply(Action::Edit { tab, op: EditOp::Insert("Y".into()) }, &w);
        assert_eq!(state.docs.get(doc).unwrap().text.to_string(), "XYone two");
        // The paste, then the run of typing: two, not one and not three.
        assert_eq!(state.docs.get(doc).unwrap().history.steps().len(), 2);
    }

    /// Saving with the setting on takes the spaces off the ends of every line,
    /// without touching the terminator — including the line a caret is resting
    /// on, which rides the edit down to the end of what is left.
    #[test]
    fn saving_trims_the_ends_of_lines_including_the_one_under_a_caret() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.settings_mut().trim_trailing_whitespace_on_save = true;
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;

        state.docs.get_mut(doc).unwrap().text =
            Rope::from_str("one   \ntwo\t\nthree\n    \n");
        // A caret at the end of the indented blank line: it is trimmed like any
        // other, and the caret comes back to the start of the line.
        let at = state.docs.get(doc).unwrap().text.line_to_char(3) + 4;
        state
            .views
            .get_mut(&tab)
            .unwrap()
            .set_carets(vec![Caret { anchor: at, cursor: at, goal_col: None, primary: true }]);

        state.tidy_for_save(tab, doc, &w);
        assert_eq!(
            state.docs.get(doc).unwrap().text.to_string(),
            "one\ntwo\nthree\n\n"
        );
        let caret = state.views.get(&tab).unwrap().carets()[0].cursor;
        assert_eq!(caret, state.docs.get(doc).unwrap().text.line_to_char(3));
        // And it is one undo, not four.
        assert_eq!(state.docs.get(doc).unwrap().history.steps().len(), 1);
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(
            state.docs.get(doc).unwrap().text.to_string(),
            "one   \ntwo\t\nthree\n    \n"
        );
    }

    /// After a save, only the lines typed in since are looked at again — the
    /// point of remembering them at all.
    #[test]
    fn a_saved_buffer_only_trims_what_has_been_typed_since() {
        use crate::state::document::Touched;
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.settings_mut().trim_trailing_whitespace_on_save = true;
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;

        state.docs.get_mut(doc).unwrap().text = Rope::from_str("a  \nb  \nc  \n");
        // As if it had just been written out: nothing has been typed since.
        state.docs.get_mut(doc).unwrap().touched.saved();
        state.tidy_for_save(tab, doc, &w);
        assert_eq!(
            state.docs.get(doc).unwrap().text.to_string(),
            "a  \nb  \nc  \n",
            "no line has been edited, so no line is read"
        );

        // Type on the second line, and that is the one that gets trimmed.
        let at = state.docs.get(doc).unwrap().text.line_to_char(1) + 1;
        state
            .views
            .get_mut(&tab)
            .unwrap()
            .set_carets(vec![Caret { anchor: at, cursor: at, goal_col: None, primary: true }]);
        state.apply(Action::Edit { tab, op: EditOp::Paste("X".into()) }, &w);
        assert_eq!(
            state.docs.get(doc).unwrap().touched,
            Touched::Lines(vec![1])
        );
        state.tidy_for_save(tab, doc, &w);
        assert_eq!(state.docs.get(doc).unwrap().text.to_string(), "a  \nbX\nc  \n");
    }

    /// Double click, keep the button down, and the selection grows by whole
    /// words in either direction — the word you started on always stays in it.
    #[test]
    fn dragging_out_of_a_double_click_selects_whole_words() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.doc_of(tab).unwrap().version;
        let _ = doc;
        state.apply(
            Action::Edit {
                tab,
                op: EditOp::Paste("hello there world".into()),
            },
            &w,
        );

        let selection = |state: &AppState| {
            let view = state.view(tab).unwrap();
            let caret = view.carets()[0];
            let (from, to) = caret.range();
            state.doc_of(tab).unwrap().text.slice(from..to).to_string()
        };

        // The double click takes "hello".
        state.apply(Action::SelectWord { tab, pos: Some(2), add: false }, &w);
        assert_eq!(selection(&state), "hello");

        // Dragging right into "there" takes it whole, from the middle of it.
        state.apply(Action::ExtendCursorWords { tab, pos: 8 }, &w);
        assert_eq!(selection(&state), "hello there");

        // Further right, and the third word comes too.
        state.apply(Action::ExtendCursorWords { tab, pos: 14 }, &w);
        assert_eq!(selection(&state), "hello there world");

        // Back to the word it started on, and that is all that is left.
        state.apply(Action::ExtendCursorWords { tab, pos: 3 }, &w);
        assert_eq!(selection(&state), "hello");
    }

    /// Double-clicking between two quotes takes the blanks that are there.
    /// There is no word to take, and an empty selection is the editor saying
    /// there was nothing to point at when the run of spaces is exactly what was
    /// pointed at. It stops at the line ending, so the gesture never reaches
    /// into a line the pointer was not on.
    #[test]
    fn a_double_click_in_a_run_of_blanks_takes_the_run() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        state.apply(
            Action::Edit {
                tab,
                op: EditOp::Paste("a(\"    \")\n    b".into()),
            },
            &w,
        );
        let selection = |state: &AppState| {
            let view = state.view(tab).unwrap();
            let (from, to) = view.carets()[0].range();
            state.doc_of(tab).unwrap().text.slice(from..to).to_string()
        };

        // Inside the quotes: the four spaces, and neither quote.
        state.apply(Action::SelectWord { tab, pos: Some(4), add: false }, &w);
        assert_eq!(selection(&state), "    ");

        // The indent of the next line is its own run: the newline is not blank
        // enough to join them.
        state.apply(Action::SelectWord { tab, pos: Some(12), add: false }, &w);
        assert_eq!(selection(&state), "    ");

        // And a word is still a word.
        state.apply(Action::SelectWord { tab, pos: Some(0), add: false }, &w);
        assert_eq!(selection(&state), "a");
    }

    /// The same gesture the other way: the word it started on is still in it.
    #[test]
    fn a_word_drag_leftwards_keeps_the_word_it_started_on() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        state.apply(
            Action::Edit {
                tab,
                op: EditOp::Paste("hello there world".into()),
            },
            &w,
        );

        state.apply(Action::SelectWord { tab, pos: Some(13), add: false }, &w);
        let view = state.view(tab).unwrap();
        let (from, to) = view.carets()[0].range();
        assert_eq!(state.doc_of(tab).unwrap().text.slice(from..to).to_string(), "world");

        state.apply(Action::ExtendCursorWords { tab, pos: 1 }, &w);
        let view = state.view(tab).unwrap();
        let (from, to) = view.carets()[0].range();
        assert_eq!(
            state.doc_of(tab).unwrap().text.slice(from..to).to_string(),
            "hello there world"
        );
    }

    /// The complaints above a hover's rule are washed in the colour of their
    /// own severity, which means each block of rendered text has to be paired
    /// back up with the diagnostic that wrote it — including one whose message
    /// runs to several lines, and the last one, which butts against the rule.
    #[test]
    fn every_complaint_is_banded_with_its_own_severity() {
        use crate::state::document::Diagnostic;
        let doc = {
            let mut doc = Document::new(None, Rope::from_str("let x = 1;\n"));
            doc.diagnostics.accept(
                doc.version,
                vec![
                    Diagnostic {
                        said: Default::default(),
                        line: 0,
                        start_u16: 0,
                        end_u16: 3,
                        end_line: 0,
                        severity: Severity::Error,
                        message: "cannot find value\n\nin this scope".into(),
                        source: Some("rustc".into()),
                        unused: false,
                        deprecated: false,
                        related: Vec::new(),
                        page: None,
                    },
                    Diagnostic {
                        said: Default::default(),
                        line: 0,
                        start_u16: 0,
                        end_u16: 3,
                        end_line: 0,
                        severity: Severity::Hint,
                        message: "consider importing it".into(),
                        source: None,
                        unused: false,
                        deprecated: false,
                        related: Vec::new(),
                        page: None,
                    },
                ]
                .into(),
            );
            doc
        };

        let (markdown, severities) = diagnostics_markdown(&doc.diagnostics_at(1));
        assert_eq!(severities, vec![Severity::Error, Severity::Hint]);
        // With an answer under it, as a real hover has.
        let rendered = crate::syntax::markdown::render(
            &format!("{markdown}```rust\nlet x: i32\n```"),
            Language::Rust,
            None,
        );
        let bands = bands_for(&rendered.text, markdown.lines().count(), &severities);

        assert_eq!(bands.len(), 2, "{:?} for\n{}", bands, rendered.text);
        assert_eq!(bands[0].severity, Severity::Error);
        assert_eq!(bands[1].severity, Severity::Hint);
        // Disjoint and in order. A complaint keeps the lines it was written on,
        // and the blank one inside its message is collapsed rather than
        // splitting it into a third complaint.
        assert!(bands[0].to <= bands[1].from);
        assert_eq!(bands[0].to - bands[0].from, 2);
        assert_eq!(bands[1].to - bands[1].from, 1);
        // And nothing is banded below the complaints, where the answer lives.
        assert!(bands.iter().all(|b| b.to <= markdown.lines().count()));
    }

    /// "Close others" tidies away the scratch tabs, which is what it is for.
    /// A buffer someone typed in and emptied again holds nothing and has no
    /// path to hold it against, so it is not dirty and there is nothing to ask
    /// about; a buffer with actual text in it still is, and still stays.
    #[test]
    fn close_others_takes_an_empty_scratch_tab_and_leaves_a_written_one() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();

        // The one to keep.
        state.apply(Action::NewFile, &w);
        let keep = state.active_tab_id().unwrap();

        // Typed in and emptied again: nothing to lose, so nothing to mark.
        state.apply(Action::NewFile, &w);
        let empty = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab: empty, op: EditOp::Paste("x".into()) }, &w);
        state.apply(Action::Edit { tab: empty, op: EditOp::Backspace }, &w);
        assert!(!state.doc_of(empty).unwrap().is_dirty());
        assert_eq!(state.doc_of(empty).unwrap().text.len_chars(), 0);

        // Typed in and left that way: work, and it stays.
        state.apply(Action::NewFile, &w);
        let written = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab: written, op: EditOp::Paste("hello".into()) }, &w);

        let at = state.win().tabs.iter().position(|t| t.id == keep).unwrap();
        state.apply(Action::CloseOtherTabs { keep: at, force: false }, &w);

        let left: Vec<_> = state.win().tabs.iter().map(|t| t.id).collect();
        assert!(left.contains(&keep), "the tab it was told to keep");
        assert!(left.contains(&written), "a buffer with text in it is work");
        assert!(!left.contains(&empty), "an emptied scratch buffer is not");
    }

    /// Where you were working outlives the run. The offsets are gone with the
    /// ropes, so what comes back is the file and the line — which is what a
    /// file on disk can be asked for, and enough to go back to.
    #[test]
    fn the_trail_comes_back_with_the_session() {
        let (mut state, w, first) = with_a_file();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/other.rs")),
            Rope::from_str(&"line\n".repeat(80)),
        ));
        state.open_doc_tab(doc);
        let second = state.active_tab_id().unwrap();
        state.apply(Action::SelectTab(0), &w);
        state.apply(Action::SelectTab(1), &w);
        state.apply(Action::GotoLine { tab: second, line: 60 }, &w);
        state.apply(
            Action::Edit {
                tab: second,
                op: EditOp::Insert("hello".into()),
            },
            &w,
        );

        let session = state.session();
        let saved: Vec<(PathBuf, usize, bool)> = session.places.clone();
        assert_eq!(
            saved.last(),
            Some(&(PathBuf::from("/tmp/other.rs"), 60, true)),
            "the place we were last working, and that it was worked in"
        );
        assert!(
            saved.iter().any(|(path, _, _)| Some(path.as_path())
                == state.docs[state.views[&first].doc].path.as_deref()),
            "and the file we were in before it"
        );

        // Read back, the whole trail is behind you: the first back is the
        // last place you were, and it walks on in the order they were left.
        let mut back = jumps::Trail::restored(saved);
        assert_eq!(
            back.back(&|_| true).map(|place| place.at.clone()),
            Some(jumps::At::Closed {
                path: PathBuf::from("/tmp/other.rs"),
                line: 60,
            }),
            "last night's last place, not the one before it"
        );
        assert_eq!(
            back.back(&|_| true).map(|place| place.at.clone()),
            Some(jumps::At::Closed {
                path: PathBuf::from("/tmp/other.rs"),
                line: 0,
            }),
        );
        assert_eq!(
            back.back(&|_| true).map(|place| place.at.clone()),
            Some(jumps::At::Closed {
                path: state.docs[state.views[&first].doc].path.clone().unwrap(),
                line: 0,
            }),
        );
    }

    /// The palette opens on the command it last ran, so using one twice is the
    /// chord and Enter — and what it runs is the same `Command` a chord would,
    /// resolved after it has closed rather than while it holds the keyboard.
    #[test]
    fn the_palette_reopens_on_what_it_last_ran() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);

        state.apply(Action::OpenPalette(palette::Kind::Command), &w);
        assert_eq!(state.win().palette.as_ref().map(|p| p.selected), Some(0));

        let wrap = crate::keymap::Command::ToggleWordWrap;
        let pick = |state: &mut AppState, wanted: &crate::keymap::Command| {
            let row = crate::keymap::Command::catalogue().iter().position(|(_, command)| command == wanted);
            state.apply(Action::OpenPalette(palette::Kind::Command), &w);
            state.apply(Action::AcceptPalette(Some(row.unwrap())), &w);
        };
        pick(&mut state, &wrap);
        assert!(state.win().palette.is_none());
        let view = state.focus().unwrap();
        assert_eq!(
            state.views[&view].prefs.word_wrap,
            Some(true),
            "the command it picked actually ran"
        );

        state.apply(Action::OpenPalette(palette::Kind::Command), &w);
        let at = crate::keymap::Command::catalogue()
            .iter()
            .position(|(_, command)| *command == wrap)
            .unwrap();
        assert_eq!(state.win().palette.as_ref().map(|p| p.selected), Some(at));
        state.apply(Action::ClosePalette, &w);

        // What was not picked there is not what it opens on: a button's
        // command, or the line typed into the palette "Go to Line" opens.
        state.apply(Action::RunCommand(crate::keymap::Command::ShowLog), &w);
        state.apply(Action::OpenPalette(palette::Kind::Line), &w);
        state.apply(Action::SetPaletteQuery("1".into()), &w);
        state.apply(Action::AcceptPalette(None), &w);
        assert!(state.win().palette.is_none());
        state.apply(Action::OpenPalette(palette::Kind::Command), &w);
        assert_eq!(state.win().palette.as_ref().map(|p| p.selected), Some(at));
        // Typing is a different list, so the pick goes back to the top of it.
        state.apply(Action::SetPaletteQuery("save".into()), &w);
        assert_eq!(state.win().palette.as_ref().map(|p| p.selected), Some(0));
        state.apply(Action::ClosePalette, &w);

        // It belongs to the window it was run in: the next window along has
        // its own work going on and has not run anything yet.
        state.apply(Action::NewWindow, &w);
        state.apply(Action::OpenPalette(palette::Kind::Command), &w);
        assert_eq!(state.win().palette.as_ref().map(|p| p.selected), Some(0));
        state.apply(Action::ClosePalette, &w);
        let other = crate::keymap::Command::ToggleMinimap;
        pick(&mut state, &other);

        // And both survive a restart, each in the window that ran it.
        let session = state.session();
        assert_eq!(session.last_command.as_deref(), Some("Toggle Word Wrap"));
        let mut back = AppState::default();
        back.restore_session(session, &w);
        assert_eq!(back.windows[0].last_command, Some(wrap));
        assert_eq!(back.windows[1].last_command, Some(other));
    }

    /// A dialog opens where the user is, not where the project is: the folder
    /// the sidebar points at while that is the half being worked in, else the
    /// folder of the last file on disk the editor showed.
    #[test]
    fn a_dialog_opens_where_the_user_is_working() {
        use crate::state::filetree::{DirListing, FsEntry};
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.win_mut().tree.add_root(PathBuf::from("/p"), true);
        // The sidebar showing it, as adding a folder leaves it: a click is a
        // click on a row, and a row is under a root.
        state.win_mut().tree.add_root(PathBuf::from("/p"), true);

        state.win_mut().tree.expand(&crate::state::filetree::Place::root(PathBuf::from("/p").clone()));
        assert_eq!(state.cwd(), Some(PathBuf::from("/p")));

        // A file in the editor: a dialog starts in the folder holding it.
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/p/src/main.rs")),
            Rope::new(),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::PlaceCursor { tab, pos: 0, extend: false }, &w);
        assert_eq!(state.cwd(), Some(PathBuf::from("/p/src")));

        // An unsaved buffer has no folder of its own, so it keeps the one the
        // editor was last in — which is where it will want to be saved.
        state.apply(Action::NewFile, &w);
        assert_eq!(state.cwd(), Some(PathBuf::from("/p/src")));

        // Clicking in the sidebar moves it. A folder is itself…
        let entry = |name: &str, is_dir| std::sync::Arc::new(FsEntry {
            path: PathBuf::from(format!("/p/{name}")),
            name: name.into(),
            is_dir,
            is_link: false,
        });
        state.tree_cache.listed(
            PathBuf::from("/p"),
            DirListing {
                entries: vec![entry("assets", true), entry("README.md", false)],
                ..Default::default()
            },
        );
        state.apply(
            Action::SelectPath {
                root: None,
                path: PathBuf::from("/p/assets"),
                mode: SelectMode::Replace,
            },
            &w,
        );
        assert_eq!(state.cwd(), Some(PathBuf::from("/p/assets")));
        // …and a file is the folder it is in.
        state.apply(
            Action::SelectPath {
                root: None,
                path: PathBuf::from("/p/README.md"),
                mode: SelectMode::Replace,
            },
            &w,
        );
        assert_eq!(state.cwd(), Some(PathBuf::from("/p")));

        // Back in the editor, and the sidebar stops answering for where we are.
        state.apply(Action::SelectTab(0), &w);
        assert_eq!(state.cwd(), Some(PathBuf::from("/p/src")));
    }

    /// A path is copied relative to the folder it is shown under — the
    /// innermost one, so promoting a folder changes what its files are below —
    /// and Shift puts a `/` in front of it: the same path, read from the root
    /// of the project rather than from wherever the paste lands.
    #[test]
    fn a_relative_path_is_relative_to_the_folder_it_is_shown_under() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.tree_mut().add_root(PathBuf::from("/p"), false);
        state.tree_mut().add_root(PathBuf::from("/p/deep/nested"), false);
        let file = PathBuf::from("/p/deep/nested/a b.rs");
        assert_eq!(state.relative_path(&file), PathBuf::from("a b.rs"));
        assert_eq!(
            state.relative_path(Path::new("/p/src/main.rs")),
            PathBuf::from("src/main.rs")
        );
        // Nothing in the sidebar holds it, so there is nothing to be below.
        assert_eq!(
            state.relative_path(Path::new("/elsewhere/x.rs")),
            PathBuf::from("/elsewhere/x.rs")
        );

        // The command copies it escaped, and Shift reads it from the root —
        // the same text with a `/` in front of it, never this machine's path.
        // From a menu, from the palette or as part of a chord alike, since what
        // answers is the modifiers the frame was drawn with rather than the
        // widget that was clicked.
        let target = crate::keymap::command::Target::Paths(vec![file.clone()]);
        let copied = |state: &AppState| match crate::keymap::Command::CopyRelativePath
            .to_action_for(state, &target)
        {
            Some(Action::CopyText(text)) => text,
            _ => panic!("a path to copy resolves to copying text"),
        };
        assert_eq!(copied(&state), "a%20b.rs");
        state.apply(Action::SetModifiers(egui::Modifiers::SHIFT), &w);
        assert_eq!(copied(&state), "/a%20b.rs");
        assert_eq!(
            state.relative_path(Path::new("/p/src/main.rs")),
            PathBuf::from("/src/main.rs")
        );
        // Where a name may have one in it, the other slash is part of the name.
        #[cfg(unix)]
        {
            let odd = crate::keymap::command::Target::Paths(vec![PathBuf::from("/p/a\\b #é.rs")]);
            assert!(matches!(
                crate::keymap::Command::CopyRelativePath.to_action_for(&state, &odd),
                Some(Action::CopyText(text)) if text == "/a%5Cb%20%23%C3%A9.rs"
            ));
        }
        // With the slashes a link has, whichever the system's own are.
        let below = crate::keymap::command::Target::Paths(vec![Path::new("/p").join("src").join("main.rs")]);
        assert!(matches!(
            crate::keymap::Command::CopyRelativePath.to_action_for(&state, &below),
            Some(Action::CopyText(text)) if text == "/src/main.rs"
        ));
        // Nothing holds it, so there is nothing to be below and nothing for
        // the slash to say: the whole path, as without the modifier.
        assert_eq!(
            state.relative_path(Path::new("/elsewhere/x.rs")),
            PathBuf::from("/elsewhere/x.rs")
        );
        // And back to the relative one the moment it is let go.
        state.apply(Action::SetModifiers(egui::Modifiers::NONE), &w);
        assert_eq!(copied(&state), "a%20b.rs");
    }

    /// A drag down the line numbers takes whole lines, in either direction, and
    /// crossing back over where it started flips the selection rather than
    /// leaving a line behind.
    #[test]
    fn dragging_the_gutter_selects_whole_lines() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            None,
            Rope::from_str(&(0..10).map(|n| format!("line {n}\n")).collect::<String>()),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        let start_of = |state: &AppState, line: usize| state.docs[doc].text.line_to_char(line);

        // The press: the whole line pressed on, terminator included.
        let third = start_of(&state, 3);
        state.apply(
            Action::SelectLine { tab, pos: Some(third), add: false },
            &w,
        );
        assert_eq!(
            state.views[&tab].carets()[0].range(),
            (third, start_of(&state, 4))
        );

        // Down to the seventh: every line from the third through it.
        state.apply(
            Action::ExtendCursorLines { tab, pos: start_of(&state, 7) + 2 },
            &w,
        );
        assert_eq!(
            state.views[&tab].carets()[0].range(),
            (third, start_of(&state, 8))
        );

        // Back up past where it began: the third line is still in, the ones
        // below it are not, and the anchor has moved to the far side.
        state.apply(
            Action::ExtendCursorLines { tab, pos: start_of(&state, 1) + 3 },
            &w,
        );
        assert_eq!(
            state.views[&tab].carets()[0].range(),
            (start_of(&state, 1), start_of(&state, 4))
        );

        // And down again to the last line, which ends at the end of the file.
        let len = state.docs[doc].len_chars();
        state.apply(
            Action::ExtendCursorLines { tab, pos: len },
            &w,
        );
        assert_eq!(state.views[&tab].carets()[0].range(), (third, len));
    }

    /// A tab opens next to the one it was opened from, not at the end of the
    /// strip — and the tabs that were there keep their order.
    #[test]
    fn a_new_tab_opens_to_the_right_of_the_focused_one() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        state.apply(Action::NewFile, &w);
        state.apply(Action::NewFile, &w);
        let (first, second, third) = (
            state.win().tabs[0].id,
            state.win().tabs[1].id,
            state.win().tabs[2].id,
        );
        // Opened one after another, each at the end: that *is* to the right.
        assert_eq!(state.active_tab_id(), Some(third));

        state.apply(Action::SelectTab(0), &w);
        state.apply(Action::NewFile, &w);
        let made = state.active_tab_id().unwrap();
        let order: Vec<TabId> = state.win().tabs.iter().map(|t| t.id).collect();
        assert_eq!(order, [first, made, second, third]);
        assert_eq!(state.win().active_tab, Some(1));
    }

    /// Dragging a tab out of the window carries the *view*, not a copy of it:
    /// the carets, the selection and the scroll arrive in the new window
    /// exactly as they left, and the file is not read again.
    #[test]
    fn a_tab_dragged_out_takes_its_carets_and_its_scroll_with_it() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        state.apply(Action::NewFile, &w);
        let moved = state.win().tabs[1].id;
        let doc = state.views[&moved].doc;
        if let Some(view) = state.views.get_mut(&moved) {
            view.set_cursor(0, false);
            view.scroll_y = 7.0;
        }

        state.apply(Action::TabToNewWindow(1), &w);
        assert_eq!(state.windows().len(), 2);
        assert_eq!(state.win_by(state.windows()[0].id).unwrap().tabs.len(), 1);
        let new_window = state.windows()[1].id;
        assert_eq!(state.win_by(new_window).unwrap().tabs[0].id, moved);
        // Same view, same document — nothing was rebuilt on the way over.
        assert_eq!(state.views[&moved].doc, doc);
        assert_eq!(state.views[&moved].scroll_y, 7.0);
        assert_eq!(state.docs.len(), 2);

        // And the window left behind still points at a tab it has.
        let left = state.win_by(state.windows()[0].id).unwrap();
        assert_eq!(left.active_tab, Some(0));
    }

    /// How a view draws belongs to the view. Wrapping the tab you are reading
    /// must not wrap the clone beside it — same rope, two windows onto it, and
    /// only one of them was asked to change shape. And it must not be written
    /// to `settings.json`, which is what says how a view nobody has told
    /// anything draws.
    #[test]
    fn wrapping_one_view_leaves_the_other_views_and_the_settings_alone() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        state.apply(Action::CloneTab(0), &w);
        let (first, second) = (state.win().tabs[0].id, state.win().tabs[1].id);
        assert_eq!(state.views[&first].doc, state.views[&second].doc);
        let wraps = |state: &AppState, id: TabId| {
            state.views[&id].prefs.word_wrap(state.settings(), None)
        };
        assert!(!wraps(&state, first));

        // The clone is the active tab, so it is the one the toggle lands on.
        state.apply(Action::ToggleWordWrap, &w);
        assert!(wraps(&state, second));
        assert!(!wraps(&state, first));

        // The default did not move, so a view opened now is unwrapped — and
        // the file the settings are written from does not mention it.
        assert!(!state.settings().word_wrap);
        state.apply(Action::NewFile, &w);
        let third = state.active_tab_id().unwrap();
        assert!(!wraps(&state, third));
        assert_eq!(state.views[&third].prefs.word_wrap, None);

        // Toggled back, the view has nothing to say again rather than an
        // opinion that happens to agree: that is what keeps it following a
        // default that changes later, and out of the session.
        state.apply(Action::SelectTab(1), &w);
        state.apply(Action::ToggleWordWrap, &w);
        assert_eq!(state.views[&second].prefs.word_wrap, None);
    }

    /// A default changed in the file reaches the views that never disagreed,
    /// and none of the ones that did. The sixth rule, per view.
    #[test]
    fn a_read_of_the_file_leaves_a_view_that_said_something_alone() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        state.apply(Action::CloneTab(0), &w);
        let (first, second) = (state.win().tabs[0].id, state.win().tabs[1].id);
        // The clone is active: it is the one that says something.
        state.apply(Action::ToggleWordWrap, &w);

        let mut settings = state.settings().clone();
        settings.word_wrap = true;
        settings.minimap = false;
        state.apply_settings(settings);

        // The one that never said anything follows the file, in both.
        assert!(state.views[&first].prefs.word_wrap(state.settings(), None));
        assert!(!state.views[&first].prefs.minimap(state.settings(), None));
        // The one that did keeps what it said — which now agrees with the file
        // about wrapping, and still follows it about the minimap.
        assert!(state.views[&second].prefs.word_wrap(state.settings(), None));
        assert!(!state.views[&second].prefs.minimap(state.settings(), None));
    }

    // ---- the settings window ---------------------------------------------

    /// One settings window, whatever asks for it, and it is a shell with
    /// nothing in it: no tabs, no folders, no project.
    #[test]
    fn there_is_one_settings_window_and_it_holds_nothing() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::OpenSettings, &w);
        let id = state.settings_window().expect("a settings window");
        assert_eq!(state.windows().len(), 2);
        assert!(state.win_by(id).unwrap().tabs.is_empty());
        assert!(state.win_by(id).unwrap().tree.roots().is_empty());

        // Asking again raises the one that is up rather than opening a second.
        state.apply(Action::OpenSettings, &w);
        assert_eq!(state.windows().len(), 2);
        assert_eq!(state.settings_window(), Some(id));

        // And it is not written to the session: there is nothing in it that
        // was open, and an empty shell next start is a window to close by
        // hand.
        assert!(state.session().windows.is_empty());
    }

    /// A setting is applied as it is edited — that is the preview — and Cancel
    /// puts back exactly what this window moved.
    #[test]
    fn cancel_puts_back_what_the_settings_window_moved() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let was_size = state.settings().font_size;
        state.apply(Action::OpenSettings, &w);

        state.apply(
            Action::SetSetting {
                group: SettingsGroup::Settings,
                name: "font_size".into(),
                value: serde_json::json!(21.0),
            },
            &w,
        );
        state.apply(
            Action::SetSetting {
                group: SettingsGroup::Theme,
                name: "sidebar_width".into(),
                value: serde_json::json!(321.0),
            },
            &w,
        );
        state.apply(
            Action::SetSetting {
                group: SettingsGroup::Colors(Shade::Dark),
                name: "accent".into(),
                value: serde_json::json!("#ff0000"),
            },
            &w,
        );
        // In force everywhere the moment it was said: there is one editor, and
        // the preview is the editor.
        assert_eq!(state.settings().font_size, 21.0);
        assert_eq!(state.metrics().sidebar_width, 321.0);
        assert_eq!(state.theme().accent, egui::Color32::from_rgb(255, 0, 0));

        state.apply(Action::CloseSettings { keep: false }, &w);
        assert_eq!(state.settings().font_size, was_size);
        assert_eq!(
            state.metrics().sidebar_width,
            crate::user::theme::Metrics::default().sidebar_width
        );
        assert_eq!(
            state.theme().accent,
            crate::user::colors::Colors::built_in(Shade::Dark).accent
        );
        assert!(state.settings_window().is_none());
        assert_eq!(state.windows().len(), 1);
    }

    /// And puts back *only* that. A zoom chord in the window next door while
    /// the page is open is not the page's to take away.
    #[test]
    fn cancel_leaves_alone_what_another_window_changed() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::OpenSettings, &w);
        state.apply(
            Action::SetSetting {
                group: SettingsGroup::Settings,
                name: "font_size".into(),
                value: serde_json::json!(21.0),
            },
            &w,
        );
        // Somewhere else entirely, and by a chord rather than by the page.
        state.apply(Action::SetZoom(1.5), &w);

        state.apply(Action::CloseSettings { keep: false }, &w);
        assert_eq!(state.settings().font_size, Settings::default().font_size);
        assert_eq!(state.settings().zoom, 1.5, "not this window's to put back");
    }

    /// Save keeps what is already in force, and is the only moment the two
    /// settings that cannot be previewed are applied at all — which is what
    /// asks for the restart.
    #[test]
    fn save_keeps_it_and_the_two_that_restart_wait_for_it() {
        let (w, _rx) = Workers::new();
        let mut state = AppState { settings_read: true, ..Default::default() };
        state.apply(Action::OpenSettings, &w);
        state.apply(
            Action::SetSetting {
                group: SettingsGroup::Settings,
                name: "tab_width".into(),
                value: serde_json::json!(8),
            },
            &w,
        );
        let decorations = state.settings().window_decorations;
        state.apply(
            Action::SetSetting {
                group: SettingsGroup::Settings,
                name: "window_decorations".into(),
                value: serde_json::json!(!decorations),
            },
            &w,
        );
        // Not applied, and so nothing restarted: a preview that took the
        // window doing the previewing with it would be no preview at all.
        assert_eq!(state.settings().window_decorations, decorations);
        assert!(!state.should_restart);

        state.apply(Action::CloseSettings { keep: true }, &w);
        assert_eq!(state.settings().tab_width, 8);
        assert_eq!(state.settings().window_decorations, !decorations);
        assert!(state.should_restart);
    }

    /// Defaults puts everything back to what the editor ships with — and it is
    /// this window's doing like any other change, so Cancel takes it back.
    /// The zoom and the font size stay as they were set.
    #[test]
    fn defaults_is_undone_by_cancel_like_anything_else() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::SetZoom(1.5), &w);
        state.apply(Action::SetFontSize(20.0), &w);
        let tab_width = Settings::default().tab_width + 4;
        state.apply(
            Action::SetSetting {
                group: SettingsGroup::Settings,
                name: "tab_width".into(),
                value: serde_json::json!(tab_width),
            },
            &w,
        );
        assert_eq!(state.settings().tab_width, tab_width);
        state.apply(Action::OpenSettings, &w);
        state.apply(Action::ResetSettings { group: None }, &w);
        assert_eq!(state.settings().tab_width, Settings::default().tab_width);
        assert_eq!(state.settings().zoom, 1.5, "the zoom is kept");
        assert_eq!(state.settings().font_size, 20.0, "and the size of the code");
        state.apply(Action::CloseSettings { keep: false }, &w);
        assert_eq!(state.settings().tab_width, tab_width);
    }

    /// The settings window is not somewhere left to look: closing the last
    /// window you work in is quitting whether or not it is up, and unsaved
    /// work is never handed to a window with no tab bar.
    #[test]
    fn the_settings_window_is_not_a_window_to_be_left_with() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let first = state.windows()[0].id;
        state.apply(Action::OpenSettings, &w);
        state.apply(Action::CloseWindow(first), &w);
        assert!(state.should_quit);
    }

    /// The same rule across windows. A second window is a shell, not a second
    /// copy of anything: the file it shows is the rope the first window is
    /// showing, so an edit made in either is the edit, and closing one window
    /// leaves the file open in the other.
    #[test]
    fn a_second_window_shows_a_clone_not_a_second_buffer() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let path = crate::disk::real(crate::testing::temp_root())
            .unwrap()
            .join("one-buffer-window-test.rs");
        state.apply(
            Action::FileLoaded {
                path: path.clone(),
                text: "fn main() {}\n".into(),
                disk: None,
            },
            &w,
        );
        let first = state.windows()[0].id;

        state.apply(Action::OpenInNewWindow(Some(path.clone())), &w);
        assert_eq!(state.windows().len(), 2);
        // Two windows, two tabs, two sets of carets — and one rope.
        assert_eq!(state.docs.len(), 1);
        assert_eq!(state.windows()[0].tabs.len(), 1);
        assert_eq!(state.windows()[1].tabs.len(), 1);
        let here = state.windows()[0].tabs[0].id;
        let there = state.windows()[1].tabs[0].id;
        assert_eq!(state.views[&here].doc, state.views[&there].doc);
        // The new window is the one commands act on, and it is showing it.
        assert_eq!(state.win().id, state.windows()[1].id);
        assert_eq!(state.win().active_tab, Some(0));

        // An edit through the second window is the first window's text.
        state.apply(
            Action::Edit {
                tab: there,
                op: EditOp::Insert("x".into()),
            },
            &w,
        );
        let doc = state.views[&here].doc;
        assert!(state.docs[doc].text.to_string().starts_with('x'));

        // Two windows asking for one file while it is still being read both
        // get a view of it — the second must not quietly take the first's.
        let pending = state.windows()[0].id;
        let other = state.windows()[1].id;
        let waiting = crate::disk::real(crate::testing::temp_root())
            .unwrap()
            .join("one-buffer-race-test.rs");
        state.apply(Action::FocusWindow(pending), &w);
        state.apply(Action::OpenPath(waiting.clone()), &w);
        state.apply(Action::FocusWindow(other), &w);
        state.apply(Action::OpenPath(waiting.clone()), &w);
        state.apply(
            Action::FileLoaded {
                path: waiting.clone(),
                text: "shared\n".into(),
                disk: None,
            },
            &w,
        );
        assert_eq!(state.windows()[0].tabs.len(), 2);
        assert_eq!(state.windows()[1].tabs.len(), 2);
        let raced = state.doc_by_path(&waiting).unwrap();
        assert_eq!(state.docs.len(), 2);
        assert_eq!(state.views[&state.windows()[0].tabs[1].id].doc, raced);
        assert_eq!(state.views[&state.windows()[1].tabs[1].id].doc, raced);
        state.apply(Action::CloseTab(1), &w);
        state.apply(Action::FocusWindow(pending), &w);
        state.apply(Action::CloseTab(1), &w);

        // The session remembers both, so the arrangement comes back.
        state.apply(Action::FocusWindow(other), &w);
        let session = state.session();
        assert_eq!(session.tabs[0].path.as_deref(), Some(path.as_path()));
        assert_eq!(session.windows.len(), 1);
        assert_eq!(session.windows[0].tabs[0].path.as_deref(), Some(path.as_path()));

        // Closing the second window closes its view, not the file. The buffer
        // has unsaved work in it, but the first window is showing the same
        // rope — so there is nothing at risk and nothing to move: the view
        // goes and the document stays.
        let second = state.windows()[1].id;
        state.apply(Action::CloseWindow(second), &w);
        assert_eq!(state.windows().len(), 1);
        assert_eq!(state.win().id, first);
        assert_eq!(state.docs.len(), 1);
        assert_eq!(state.doc_by_path(&path), Some(doc));
        assert!(state.views.contains_key(&here));
        assert!(!state.views.contains_key(&there));
        assert_eq!(state.win().tabs.len(), 1, "and no second tab of it next door");
    }

    /// A window is a window: closing one closes that window and nothing else,
    /// whichever it is and whichever one opened it. The platform's own window
    /// is the one exception the arrangement has, and it is only about which
    /// viewport draws what — closing it hands the root to a survivor rather
    /// than ending the editor.
    #[test]
    fn closing_a_window_is_not_closing_the_editor() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let first = state.win().id;
        assert_eq!(state.root_window(), first);
        state.apply(Action::NewWindow, &w);
        let second = state.win().id;

        // The first window goes: the second one is still here, and it is what
        // the platform's window now draws.
        state.apply(Action::CloseWindow(first), &w);
        assert!(!state.should_quit, "the editor is not what was closed");
        assert_eq!(state.windows().len(), 1);
        assert_eq!(state.win().id, second);
        assert_eq!(state.root_window(), second);
        // And it is drawn at its own size in that window, not at the size of
        // the one that closed: a window is never resized by a window next to
        // it going away, and taking over the root is the only moment one
        // could be.
        assert_eq!(state.should_place.take().map(|p| p.window), Some(second));

        // And the last one is the editor: there is nowhere left to look.
        state.apply(Action::CloseWindow(second), &w);
        assert!(state.should_quit);
    }

    /// Unsaved work walks from window to window as they close. Nothing is
    /// asked about at the door — the question is asked when the *last* window
    /// closes, which is when there is nowhere left for the buffer to go.
    #[test]
    fn unsaved_work_moves_to_the_last_window_worked_in() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let first = state.win().id;
        state.apply(Action::NewWindow, &w);
        let second = state.win().id;
        state.apply(Action::NewWindow, &w);
        let third = state.win().id;

        // An unsaved buffer in the third window, and a saved file beside it.
        state.apply(Action::NewFile, &w);
        let unsaved = state.active_tab_id().unwrap();
        state.apply(
            Action::Edit { tab: unsaved, op: EditOp::Insert("work".into()) },
            &w,
        );
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/saved.rs")),
            Rope::from_str("done\n"),
        ));
        state.open_doc_tab(doc);
        let saved = state.active_tab_id().unwrap();

        // The second window is where the user was before this one.
        state.apply(Action::FocusWindow(second), &w);
        state.apply(Action::FocusWindow(third), &w);
        state.apply(Action::CloseWindow(third), &w);

        assert_eq!(state.windows().len(), 2);
        assert!(
            state.win_by(second).unwrap().tabs.iter().any(|tab| tab.id == unsaved),
            "the buffer with work in it went next door"
        );
        assert!(!state.views.contains_key(&saved), "and the saved file simply closed");
        assert!(state.win_by(first).is_some());
    }

    /// And only where the work is actually at risk: a dirty rope another
    /// window is also showing goes nowhere, or closing a window would leave
    /// the file open twice next door for nothing.
    #[test]
    fn work_another_window_is_also_showing_is_not_moved() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let here = state.active_tab_id().unwrap();
        state.apply(
            Action::Edit { tab: here, op: EditOp::Insert("work".into()) },
            &w,
        );
        let doc = state.views[&here].doc;

        // A second window onto the same rope, and it is the one that closes.
        state.apply(Action::NewWindow, &w);
        let second = state.win().id;
        state.open_doc_tab(doc);
        let there = state.active_tab_id().unwrap();
        assert_eq!(state.views[&there].doc, doc);

        state.apply(Action::CloseWindow(second), &w);
        assert!(!state.views.contains_key(&there), "its view simply closed");
        assert!(state.views.contains_key(&here), "and the work is where it was");
        assert_eq!(state.win().tabs.len(), 1);
    }

    // ---- popups ---------------------------------------------------------

    /// A state with one tab holding one file, and the workers a reply needs to
    /// be applied. Nothing here talks to a server: replies are fed in directly,
    /// which is exactly what the supervisor thread would have sent.
    /// The editor rendered for real, and the two rects this asks about: the
    /// caret (a thin bar one row tall) and the horizontal scrollbar's thumb.
    /// Read off the shapes the frame produced, because "can the user see the
    /// caret" is a question about what was painted, not about what the state
    /// believes.
    fn painted(state: &AppState, height: f32) -> (Vec<egui::Rect>, Vec<egui::Rect>, Vec<Action>) {
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, height),
            )),
            ..Default::default()
        };
        let mut actions = Vec::new();
        let out = crate::testing::frame(&ctx, raw, |ui| {
            actions = crate::ui::render(state, ui);
        });
        let (mut carets, mut bars) = (Vec::new(), Vec::new());
        for clipped in &out.shapes {
            let egui::epaint::Shape::Rect(r) = &clipped.shape else {
                continue;
            };
            // A one-point bar a row tall: the default caret. The only other
            // hairlines the editor draws — the indent guides, the rule beside
            // the gutter — are line segments rather than rects.
            if (r.rect.width() - 1.0).abs() < 0.01 && r.rect.height() > 6.0 {
                carets.push(r.rect);
            }
            // `draw_hscrollbar` draws one 5pt-tall bar and nothing else does.
            if (r.rect.height() - 5.0).abs() < 0.01 && r.rect.width() > 20.0 {
                bars.push(r.rect);
            }
        }
        (carets, bars, actions)
    }

    /// What is painted of a colour, a frame after these events, which came once the
    /// page had the keyboard.
    fn painted_in(state: &mut AppState, w: &Workers, colour: egui::Color32, events: Vec<egui::Event>) -> Vec<egui::Rect> {
        let ctx = egui::Context::default();
        let mut found = Vec::new();
        for events in [Vec::new(), Vec::new(), events, Vec::new()] {
            let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 400.0));
            let raw = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
            let mut actions = Vec::new();
            let out = crate::testing::frame(&ctx, raw, |ui| actions = crate::ui::render(state, ui));
            for action in actions {
                state.apply(action, w);
            }
            found = out.shapes.iter().filter_map(|clipped| match &clipped.shape {
                egui::Shape::Rect(shape) if shape.fill == colour => Some(shape.rect),
                egui::Shape::LineSegment { points, stroke } if stroke.color == colour => Some(egui::Rect::from_two_pos(points[0], points[1]).expand(stroke.width / 2.0)),
                _ => None,
            }).collect();
        }
        found
    }

    #[test]
    fn a_selection_shows_on_a_line_with_nothing_in_it() {
        let (mut state, w, tab) = holding("fig\n\nplum\n");
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret { anchor: 0, ..Caret::at(7) }]);
        let selection = state.scheme().globals().selection;
        let mut rows = painted_in(&mut state, &w, selection, Vec::new());
        rows.retain(|row| row.width() > 1.0 && row.height() > 8.0);
        rows.sort_by(|a, b| a.top().total_cmp(&b.top()));
        assert_eq!(rows.len(), 3, "{rows:?}");
        assert!(rows[1].width() > 2.0 && rows[0].width() > rows[1].width() * 2.0, "{rows:?}");
    }

    /// All of it has a line under it, and what is being converted a thicker one.
    #[test]
    fn what_is_being_converted_is_marked() {
        let (mut state, w, _tab) = holding("fig");
        let text = "ab cd".to_string();
        let caret = state.scheme().globals().caret;
        let mut under = |active| {
            let event = egui::Event::Ime(egui::ImeEvent::Preedit { text: text.clone(), active_range_chars: active });
            painted_in(&mut state, &w, caret, vec![event]).into_iter().filter(|line| line.width() > 8.0).collect::<Vec<_>>()
        };
        let found = under(None);
        let [all] = found[..] else { panic!("one line under it, and there is {found:?}") };
        let found = under(Some(3..5));
        let [_, part] = found[..] else { panic!("and one under the part, and there is {found:?}") };
        assert!(part.height() > all.height() && part.width() < all.width() && part.left() > all.left(), "{all:?} {part:?}");
    }

    // ---- folding --------------------------------------------------------

    /// A little file with two blocks in it, open in one tab.
    fn folded_state() -> (AppState, TabId, DocId) {
        let text = "fn a() {\n    one();\n    two();\n}\n\nfn b() {\n    three();\n}\n";
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/f.rs")),
            Rope::from_str(text),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        (state, tab, doc)
    }

    fn at_line(state: &AppState, doc: DocId, line: usize) -> usize {
        state.docs[doc].line_range(line).0
    }

    /// Misspellings are cycled like problems, and the word lands selected so
    /// typing replaces it; grammar complaints are not misspellings.
    #[test]
    fn the_misspellings_are_cycled_and_selected() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        let mark = |line: usize, start: usize, end: usize, misspelling: bool| crate::state::document::Correction {
            line,
            start_u16: start,
            end_line: line,
            end_u16: end,
            message: "about it".into(),
            short: String::new(),
            replacements: vec!["fixed".into()],
            rule: String::new(),
            category: String::new(),
            misspelling,
            text: "word".into(),
            language: "en-US".into(),
        };
        let version = state.docs[doc].version;
        state.docs[doc].corrections.accept(
            version,
            vec![mark(1, 4, 7, true), mark(2, 4, 7, false), mark(6, 4, 9, true)],
        );
        let next = |back| Action::NextMisspelling { tab, back };
        let picked = |state: &AppState| state.views[&tab].carets()[0].range();
        state.apply(next(false), &workers);
        assert_eq!(picked(&state), (at_line(&state, doc, 1) + 4, at_line(&state, doc, 1) + 7));
        state.apply(next(false), &workers);
        assert_eq!(picked(&state).0, at_line(&state, doc, 6) + 4, "the grammar one is passed over");
        state.apply(next(false), &workers);
        assert_eq!(picked(&state).0, at_line(&state, doc, 1) + 4, "the cycle wraps");
        state.apply(next(true), &workers);
        assert_eq!(picked(&state).0, at_line(&state, doc, 6) + 4);
    }

    /// Reverting puts back git's text for the change a caret is in, and only
    /// that one, as one step that undo takes back.
    #[test]
    fn a_change_under_a_caret_goes_back_to_what_git_has() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        let base = "fn a() {\n    ONE();\n    two();\n}\n\nfn b() {\n    THREE();\n}\n";
        let ours = state.docs[doc].text.to_string();
        let caret = at_line(&state, doc, 1) + 2;
        state.views.get_mut(&tab).unwrap().set_cursor(caret, false);
        let version = state.docs[doc].version;
        state.apply(
            Action::BaseHunks { view: tab, version, hunks: Ok(diff::hunks(base, &ours)) },
            &workers,
        );
        let now = state.docs[doc].text.to_string();
        assert!(now.contains("    ONE();\n"), "{now}");
        assert!(now.contains("    three();\n"), "the other change is left alone");
        state.apply(Action::Undo { tab }, &workers);
        assert_eq!(state.docs[doc].text.to_string(), ours);
    }

    /// The status line's counts are each a way through the problems they count:
    /// the next one of that severity, wrapping at the end of the file so
    /// pressing again keeps going round. A folded block does not hide the
    /// answer — arriving inside one opens it.
    #[test]
    fn the_problems_are_cycled_one_severity_at_a_time() {
        use crate::state::document::{Diagnostic, Severity};
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        let at = |line, severity| Diagnostic {
            said: Default::default(),
            line,
            start_u16: 4,
            end_line: line,
            end_u16: 6,
            severity,
            message: format!("about line {}", line + 1),
            source: None,
            unused: false,
            deprecated: false,
            related: Vec::new(),
            page: None,
        };
        let version = state.docs[doc].version;
        // Sorted by line, the way the worker sends them.
        state.docs[doc].diagnostics.accept(
            version,
            vec![
                at(1, Severity::Warning),
                at(2, Severity::Error),
                at(6, Severity::Error),
            ]
            .into(),
        );
        let line_of = |state: &AppState| state.docs[doc].line_of(state.views[&tab].cursor());

        let next = |severity| Action::NextDiagnostic { tab, severity, back: false };
        state.apply(next(Some(Severity::Error)), &workers);
        assert_eq!(line_of(&state), 2);
        state.apply(next(Some(Severity::Error)), &workers);
        assert_eq!(line_of(&state), 6);
        // Past the last one there is the first one again.
        state.apply(next(Some(Severity::Error)), &workers);
        assert_eq!(line_of(&state), 2, "the cycle wraps");
        // Warnings are their own cycle, and the one warning is always it.
        state.apply(next(Some(Severity::Warning)), &workers);
        assert_eq!(line_of(&state), 1);
        // Nothing narrows it: whatever comes next, and backwards is the other
        // way round the same ring.
        state.apply(next(None), &workers);
        assert_eq!(line_of(&state), 2);
        state.apply(Action::NextDiagnostic { tab, severity: None, back: true }, &workers);
        assert_eq!(line_of(&state), 1);
        // One caret at the end of it: arriving somewhere is a place.
        assert_eq!(state.views[&tab].carets().len(), 1);

        // Inside a fold, which opens rather than leaving the caret out of sight.
        state.apply(
            Action::Fold { tab, at: Some(at_line(&state, doc, 0)), how: tab::FoldOp::Fold },
            &workers,
        );
        assert_eq!(state.views[&tab].folds.heads(), vec![0]);
        state.apply(next(Some(Severity::Warning)), &workers);
        state.sync_folds();
        assert_eq!(line_of(&state), 1);
        assert!(
            !state.views[&tab].folds.hides(1),
            "the block that hid the problem opened to show it"
        );
    }

    /// What the gutter asks for: the problems on the lines it is about to
    /// paint, as a slice of the sorted list rather than a walk of the file's.
    #[test]
    fn the_gutter_sees_only_the_problems_on_screen() {
        use crate::state::document::{Diagnostic, Severity};
        let (state, _tab, doc) = folded_state();
        let at = |line| Diagnostic {
            said: Default::default(),
            line,
            start_u16: 0,
            end_line: line,
            end_u16: 1,
            severity: Severity::Error,
            message: String::new(),
            source: None,
            unused: false,
            deprecated: false,
            related: Vec::new(),
            page: None,
        };
        let mut document = Document::new(None, state.docs[doc].text.clone());
        document.diagnostics.accept(0, vec![at(0), at(2), at(2), at(6)].into());
        let lines = |from, to| {
            document
                .diagnostics_in(from..to)
                .iter()
                .map(|d| d.line)
                .collect::<Vec<_>>()
        };
        assert_eq!(lines(2, 5), vec![2, 2]);
        assert_eq!(lines(3, 6), Vec::<usize>::new());
        assert_eq!(lines(0, 7), vec![0, 2, 2, 6]);
    }

    /// Folding hides the block under the line pointed at, and what is below it
    /// moves up the screen — which is what a scroll offset counts in.
    #[test]
    fn folding_a_block_takes_its_lines_off_the_screen() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        let head = at_line(&state, doc, 0);
        state.apply(
            Action::Fold { tab, at: Some(head), how: tab::FoldOp::Toggle },
            &workers,
        );
        let folds = &state.views[&tab].folds;
        assert_eq!(folds.heads(), vec![0], "the block the first line opens");
        assert_eq!(folds.visible_lines(9), 7, "two lines hidden");
        // What follows the block is the next row, and a hidden line is drawn
        // where the head that hides it is.
        assert_eq!(folds.to_visible(3), 1);
        assert_eq!(folds.to_doc(1), 3);
        assert_eq!(folds.to_visible(2), 0);

        // The same arrow again brings them back.
        state.apply(
            Action::Fold { tab, at: Some(head), how: tab::FoldOp::Toggle },
            &workers,
        );
        assert!(state.views[&tab].folds.is_empty());
    }

    /// With no character pointed at, a fold command acts at every caret — the
    /// third rule, which folding is subject to like everything else.
    #[test]
    fn a_fold_command_folds_at_every_caret() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        let carets = vec![
            Caret::at(at_line(&state, doc, 0)),
            Caret::at(at_line(&state, doc, 5)),
        ];
        state.views.get_mut(&tab).unwrap().set_carets(carets);
        state.apply(Action::Fold { tab, at: None, how: tab::FoldOp::Fold }, &workers);
        assert_eq!(state.views[&tab].folds.heads(), vec![0, 5]);

        state.apply(Action::UnfoldAll { tab }, &workers);
        assert!(state.views[&tab].folds.is_empty());
    }

    /// A caret the fold swallowed comes back to the line still on show, and
    /// Down from there lands past the whole block rather than inside it.
    #[test]
    fn a_caret_never_ends_up_in_folded_text() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        let inside = at_line(&state, doc, 1) + 4;
        state.views.get_mut(&tab).unwrap().set_cursor(inside, false);
        state.apply(Action::Fold { tab, at: None, how: tab::FoldOp::Fold }, &workers);
        assert_eq!(state.views[&tab].folds.heads(), vec![0]);
        assert_eq!(
            state.views[&tab].cursor(),
            state.docs[doc].line_range(0).1,
            "the caret came back to the line that is still on show"
        );

        state.apply(
            Action::MoveCursor { tab, motion: Motion::Down, extend: false },
            &workers,
        );
        assert_eq!(
            state.docs[doc].line_of(state.views[&tab].cursor()),
            3,
            "down is a row, so it clears the block"
        );
    }

    /// From every position in a wrapped document, Up lands exactly one visual
    /// row higher, all the way to the top — over tabs, blank lines, a word too
    /// long to break, and three wrap widths.
    ///
    /// A sweep rather than a case: the ways this can go wrong are a caret that
    /// sticks, one that skips a row, and one that lands on a wrap point (which
    /// is drawn a row further down than the row it was moved to, and so reads
    /// as no movement at all). None of the three shows up in a hand-picked
    /// example, and all three show up here.
    #[test]
    fn up_lands_one_visual_row_higher_from_anywhere() {
        let (workers, _rx) = Workers::new();
        let text = "short\n\n\taaaa bbbb cccc dddd eeee ffff gggg hhhh\nverylongwordwithnospacesatallhereokay\ntail\n\nlast line\n";
        for cols in [8usize, 13, 20] {
            let mut state = AppState::default();
            let doc = state.docs.insert(Document::new(None, Rope::from_str(text)));
            state.open_doc_tab(doc);
            let tab = state.active_tab_id().unwrap();
            let len = state.docs[doc].len_chars();
            let tw = state.settings().tab_width;
            // The visual row of a position, counted from the top of the file.
            let vrow = |state: &AppState, pos: usize| -> usize {
                let d = &state.docs[doc];
                let line = d.text.char_to_line(pos);
                let mut n = 0;
                for l in 0..line {
                    n += crate::tabs::editor::wrap_ranges(d, tw, cols, l).len();
                }
                let r = crate::tabs::editor::wrap_ranges(d, tw, cols, line);
                n + crate::tabs::editor::row_of(&r, pos - d.text.line_to_char(line))
            };
            for start in 0..=len {
                {
                    let view = state.views.get_mut(&tab).unwrap();
                    view.prefs.word_wrap = Some(true);
                    view.cols = cols;
                    view.set_cursor(start, false);
                }
                let mut rb = vrow(&state, state.views[&tab].cursor());
                for _ in 0..40 {
                    state.apply(
                        Action::MoveCursor { tab, motion: Motion::Up, extend: false },
                        &workers,
                    );
                    let after = state.views[&tab].cursor();
                    let ra = vrow(&state, after);
                    if rb > 0 {
                        assert_eq!(ra, rb - 1, "cols {cols}, from {start}: row {rb}");
                    } else {
                        assert_eq!(after, 0, "cols {cols}, from {start}: the top");
                    }
                    rb = ra;
                }
            }
        }
    }

    /// With word wrap on, Down is a *visual* row: a line worth three rows takes
    /// three presses to cross, rather than one that skips the whole paragraph.
    #[test]
    fn down_walks_the_rows_of_a_wrapped_line() {
        let (workers, _rx) = Workers::new();
        let mut state = AppState::default();
        // Ten characters per row, so the first line is three rows and the
        // second is one.
        let text = "aaaa bbbb cccc dddd eeee\nlast\n";
        let doc = state.docs.insert(Document::new(None, Rope::from_str(text)));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        {
            let view = state.views.get_mut(&tab).unwrap();
            view.prefs.word_wrap = Some(true);
            view.cols = 10;
            view.set_cursor(0, false);
        }
        let down = |state: &mut AppState| {
            state.apply(
                Action::MoveCursor { tab, motion: Motion::Down, extend: false },
                &workers,
            )
        };
        // "aaaa bbbb " / "cccc dddd " / "eeee", then the line below.
        down(&mut state);
        assert_eq!(state.views[&tab].cursor(), 10, "the second row of line one");
        down(&mut state);
        assert_eq!(state.views[&tab].cursor(), 20, "the third");
        down(&mut state);
        assert_eq!(
            state.docs[doc].line_of(state.views[&tab].cursor()),
            1,
            "and only now the next line"
        );
        // And back up the same way.
        for expected in [20, 10, 0] {
            state.apply(
                Action::MoveCursor { tab, motion: Motion::Up, extend: false },
                &workers,
            );
            assert_eq!(state.views[&tab].cursor(), expected);
        }
    }

    /// The goal column is kept within the row, so walking down a wrapped
    /// paragraph stays under itself instead of sliding to the left edge — and
    /// a caret never lands on the wrap point itself, which is drawn a row
    /// further down than the row it was moved to.
    #[test]
    fn a_wrapped_walk_keeps_its_column() {
        let (workers, _rx) = Workers::new();
        let mut state = AppState::default();
        let text = "aaaa bbbb cccc dddd eeee\n";
        let doc = state.docs.insert(Document::new(None, Rope::from_str(text)));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        {
            let view = state.views.get_mut(&tab).unwrap();
            view.prefs.word_wrap = Some(true);
            view.cols = 10;
            view.set_cursor(2, false);
        }
        state.apply(
            Action::MoveCursor { tab, motion: Motion::Down, extend: false },
            &workers,
        );
        assert_eq!(state.views[&tab].cursor(), 12, "column two of the next row");

        // Column nine of a row that breaks after the space at nine: the caret
        // stops before the break rather than on it.
        state.views.get_mut(&tab).unwrap().set_cursor(9, false);
        state.apply(
            Action::MoveCursor { tab, motion: Motion::Down, extend: false },
            &workers,
        );
        assert_eq!(state.views[&tab].cursor(), 19);
    }

    /// Folding a block around a block that is already folded, and then opening
    /// the outer one: what was inside it is on screen again and still folded.
    /// One arrow opens one layer.
    #[test]
    fn opening_a_fold_takes_off_one_layer() {
        let (workers, _rx) = Workers::new();
        let text = "class C:\n    def m(self):\n        one()\n        two()\n    def n(self):\n        three()\n";
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/f.py")),
            Rope::from_str(text),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        let inner = at_line(&state, doc, 1);
        let outer = at_line(&state, doc, 0);

        state.apply(
            Action::Fold { tab, at: Some(inner), how: tab::FoldOp::Fold },
            &workers,
        );
        assert_eq!(state.views[&tab].folds.visible_lines(7), 5);
        state.apply(
            Action::Fold { tab, at: Some(outer), how: tab::FoldOp::Fold },
            &workers,
        );
        assert_eq!(state.views[&tab].folds.visible_lines(7), 2, "all of the class");

        // Open the class: the method is back on screen, and still shut.
        state.apply(
            Action::Fold { tab, at: Some(outer), how: tab::FoldOp::Toggle },
            &workers,
        );
        let folds = &state.views[&tab].folds;
        assert_eq!(folds.visible_lines(7), 5);
        assert_eq!(folds.fold_at(1), Some(3), "the method is the fold that is left");
        assert!(folds.fold_at(0).is_none());
    }

    /// A press on the fold arrow folds, and does *nothing else*.
    ///
    /// The gutter's own meaning for a click is "select this line", and the
    /// arrow sits inside the gutter — so a press that reaches both leaves the
    /// line selected under a block that just closed. It has gone wrong twice:
    /// once because the gesture was judged by where the pointer is *now*, and
    /// once because the flag saying "this one is the arrow's" was cleared at
    /// the top of the very frame egui reports the click on.
    ///
    /// So this drives real frames — hover, press, release — and asserts the
    /// invariant across the whole width of the gutter rather than at one
    /// carefully computed pixel: wherever a press lands, it either folds or
    /// selects, never both. And at least one of them has to fold, or the sweep
    /// missed the arrows and the test is saying nothing.
    #[test]
    fn a_press_on_the_fold_arrow_folds_and_does_not_also_select_the_line() {
        let (workers, _rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/f.rs")),
            Rope::from_str("fn a() {\n    one();\n    two();\n}\n"),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();

        let ctx = egui::Context::default();
        let frame = |state: &AppState, events: Vec<egui::Event>| -> Vec<Action> {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 800.0),
                )),
                events,
                ..Default::default()
            };
            let mut actions = Vec::new();
            let _ = crate::testing::frame(&ctx, raw, |ui| actions = crate::ui::render(state, ui));
            actions
        };

        // Where the first line is on screen, in the editor's own geometry: a
        // hover popup anchored to a character hangs just under its row, so the
        // row is just above the popup and the text starts at its left edge.
        let version = state.docs[doc].version;
        let request = state.file(PendingAsk { auto: true, ..PendingAsk::new(Ask::Hover, tab, 1, doc, version) });
        state.apply(
            Action::LspReply { request, reply: LspReply::Hover("what it is".into()) },
            &workers,
        );
        frame(&state, Vec::new());
        let area = ctx
            .memory(|m| m.area_rect(egui::Id::unique(("popup", state.win().popups[0].id))))
            .expect("the popup was not drawn");
        state.apply(Action::CloseAllPopups, &workers);
        let (text_x0, row_y) = (area.left(), area.top() - 8.0);

        let press = |state: &mut AppState, at: egui::Pos2| -> Vec<Action> {
            let button = |pressed: bool| egui::Event::PointerButton {
                pos: at,
                button: egui::PointerButton::Primary,
                pressed,
                modifiers: egui::Modifiers::NONE,
            };
            // Hover first: egui reports no interaction for a press on a widget
            // the pointer has not arrived at.
            frame(state, vec![egui::Event::PointerMoved(at)]);
            let mut actions = frame(state, vec![egui::Event::PointerMoved(at), button(true)]);
            actions.extend(frame(state, vec![egui::Event::PointerMoved(at), button(false)]));
            actions
        };

        let mut folded_anywhere = false;
        // Across the gutter, from its outer edge to the first character.
        let mut x = text_x0 - 60.0;
        while x < text_x0 {
            let at = egui::Pos2::new(x, row_y);
            let actions = press(&mut state, at);
            let folds = actions
                .iter()
                .filter(|a| matches!(a, Action::Fold { .. }))
                .count();
            let selects = actions
                .iter()
                .any(|a| matches!(a, Action::SelectLine { .. } | Action::PlaceCursor { .. }));
            if folds > 0 {
                folded_anywhere = true;
                assert!(!selects, "a press at {x} folded and selected the line");
                assert_eq!(folds, 1, "a press at {x} toggled the fold twice");
            }
            // Whatever it did, put the view back for the next press.
            state.apply(Action::UnfoldAll { tab }, &workers);
            x += 2.0;
        }
        assert!(
            folded_anywhere,
            "the sweep never hit an arrow: text starts at {text_x0}"
        );
    }

    /// A folded block is one row, and a whole-line operation is about rows.
    ///
    /// Taking the head line alone is the failure that matters: select a folded
    /// function and cut it, and you get its signature with the body left
    /// orphaned behind — which is the single most likely reason to have folded
    /// it in the first place.
    #[test]
    fn a_line_operation_on_a_folded_block_takes_the_block() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        let head = at_line(&state, doc, 0);
        state.apply(
            Action::Fold { tab, at: Some(head), how: tab::FoldOp::Fold },
            &workers,
        );

        // Select Line on the folded head takes all three lines of the block,
        // terminator and all — through to the start of the line after it.
        state.views.get_mut(&tab).unwrap().set_cursor(head, false);
        state.apply(Action::SelectLine { tab, pos: None, add: false }, &workers);
        assert_eq!(
            state.views[&tab].carets()[0].range(),
            (head, at_line(&state, doc, 3)),
            "the signature was selected and the body left behind"
        );

        // And what is selected is what a cut would take.
        let text: String = state.docs[doc]
            .text
            .slice(head..at_line(&state, doc, 3))
            .to_string();
        assert_eq!(text, "fn a() {\n    one();\n    two();\n");
    }

    /// The same rule for the operations that move text: the block goes as one,
    /// rather than the head line being torn away from the body it heads.
    ///
    /// Moving it leaves it folded: the edits take out and put back the line it
    /// goes past, and what is on its own lines stays on them. Deleting it takes
    /// the fold away.
    #[test]
    fn moving_and_deleting_a_folded_block_takes_all_of_it() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        let head = at_line(&state, doc, 0);
        state.apply(
            Action::Fold { tab, at: Some(head), how: tab::FoldOp::Fold },
            &workers,
        );
        state.views.get_mut(&tab).unwrap().set_cursor(head, false);

        // Down past the `}` that closed it.
        state.apply(
            Action::Edit { tab, op: EditOp::MoveLines { down: true } },
            &workers,
        );
        state.sync_folds();
        assert_eq!(
            state.docs[doc].text.to_string(),
            "}\nfn a() {\n    one();\n    two();\n\nfn b() {\n    three();\n}\n",
            "the head was moved out of its own block"
        );
        // And deleting the row deletes the block it stands for.
        let head = at_line(&state, doc, 1);
        assert_eq!(state.views[&tab].folds.heads(), vec![1]);
        state.views.get_mut(&tab).unwrap().set_cursor(head, false);
        state.apply(Action::Edit { tab, op: EditOp::DeleteLines }, &workers);
        state.sync_folds();
        assert_eq!(
            state.docs[doc].text.to_string(),
            "}\n\nfn b() {\n    three();\n}\n"
        );
        assert!(state.views[&tab].folds.is_empty(), "nothing left to fold");
    }

    /// A view that does not fold has nothing folded, and stays that way. A
    /// view can arrive folded with folding off — restored from a session that
    /// remembered both — and a fold in force with no arrow to open it and no
    /// command that would is the preference and the screen disagreeing.
    #[test]
    fn a_view_that_does_not_fold_unfolds_what_arrives_folded() {
        let (mut state, tab, doc) = folded_state();

        // A session that remembered a fold *and* that this view does not fold,
        // restored into it.
        let session = crate::user::session::ViewSession {
            folds: vec![0],
            prefs: crate::user::session::ViewPrefs {
                folding: Some(false),
                ..Default::default()
            },
            ..Default::default()
        };
        let tab_width = state.settings().tab_width;
        let document = state.docs.get(doc).unwrap();
        let view = state.views.get_mut(&tab).unwrap();
        view.restore(&session, document, tab_width);
        assert!(!view.folds.is_empty(), "the session really did carry one");

        state.sync_folds();
        assert!(
            state.views[&tab].folds.is_empty(),
            "a fold nothing in this view could have opened"
        );

        // And with folding on, a restore keeps what it was given.
        let session = crate::user::session::ViewSession {
            folds: vec![0],
            ..Default::default()
        };
        let document = state.docs.get(doc).unwrap();
        let view = state.views.get_mut(&tab).unwrap();
        view.restore(&session, document, tab_width);
        state.sync_folds();
        assert_eq!(state.views[&tab].folds.heads(), vec![0]);
    }

    /// Typing above a fold moves every offset it holds, including the one a
    /// motion steps out to. It used to move all but that one, so a Right at the
    /// end of a folded line landed a character short for every character typed
    /// above it — and the fast path that skips the rebuild is exactly where a
    /// missed offset hides, because nothing else recomputes it.
    #[test]
    fn typing_above_a_fold_moves_where_a_motion_steps_out_to() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        state.apply(
            Action::Fold { tab, at: Some(at_line(&state, doc, 5)), how: tab::FoldOp::Fold },
            &workers,
        );
        assert_eq!(state.views[&tab].folds.heads(), vec![5]);

        // A word typed on the first line: no newline, so no fold moves line —
        // but every character below it moves by two.
        state.views.get_mut(&tab).unwrap().set_cursor(0, false);
        state.apply(
            Action::Edit { tab, op: EditOp::Insert("xy".into()) },
            &workers,
        );
        state.sync_folds();

        let head_end = state.docs[doc].line_range(5).1;
        let after = at_line(&state, doc, 7);
        state.views.get_mut(&tab).unwrap().set_cursor(head_end, false);
        state.apply(
            Action::MoveCursor { tab, motion: Motion::Right, extend: false },
            &workers,
        );
        state.sync_folds();
        assert_eq!(state.views[&tab].cursor(), after, "stepped out to a stale offset");
        assert!(!state.views[&tab].folds.is_empty(), "and it stayed shut");
    }

    /// A selection reaching into a block still covers the block once it closes:
    /// only the end that went out of sight moves, and it moves the way that
    /// keeps the selection rather than collapsing it.
    #[test]
    fn folding_under_a_selection_keeps_the_selection() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        // From the start of the file into the middle of the first block.
        let into = at_line(&state, doc, 2) + 3;
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret {
            anchor: 0,
            cursor: into,
            goal_col: None,
            primary: true,
        }]);
        state.apply(
            Action::Fold { tab, at: Some(at_line(&state, doc, 0)), how: tab::FoldOp::Fold },
            &workers,
        );

        let caret = state.views[&tab].carets()[0];
        assert_eq!(caret.anchor, 0, "the end that was in plain sight did not move");
        assert_eq!(
            caret.cursor,
            at_line(&state, doc, 3),
            "and the one that went out of sight is past the block"
        );
        assert!(!state.views[&tab].folds.is_empty());

        // A selection wholly inside the block has nothing left to show, so it
        // collapses onto the line that is still on screen.
        state.apply(Action::UnfoldAll { tab }, &workers);
        let a = at_line(&state, doc, 1) + 2;
        let b = at_line(&state, doc, 2) + 3;
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret {
            anchor: a,
            cursor: b,
            goal_col: None,
            primary: true,
        }]);
        state.apply(
            Action::Fold { tab, at: Some(at_line(&state, doc, 0)), how: tab::FoldOp::Fold },
            &workers,
        );
        let caret = state.views[&tab].carets()[0];
        let head_end = state.docs[doc].line_range(0).1;
        assert_eq!((caret.anchor, caret.cursor), (head_end, head_end));
    }

    /// Moving over a fold steps past it and leaves it shut. Right at the end of
    /// the head line is `{|` becoming `{…|`, not the block springing open.
    #[test]
    fn moving_across_a_fold_steps_over_it_and_never_opens_it() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        state.apply(
            Action::Fold { tab, at: Some(at_line(&state, doc, 0)), how: tab::FoldOp::Fold },
            &workers,
        );
        // The end of the folded line, where the mark is drawn.
        let head_end = state.docs[doc].line_range(0).1;
        let after = at_line(&state, doc, 3);
        state.views.get_mut(&tab).unwrap().set_cursor(head_end, false);

        for motion in [Motion::Right, Motion::WordRight] {
            state.views.get_mut(&tab).unwrap().set_cursor(head_end, false);
            state.apply(Action::MoveCursor { tab, motion, extend: false }, &workers);
            state.sync_folds();
            assert_eq!(state.views[&tab].cursor(), after, "{motion:?} went into the fold");
            assert!(!state.views[&tab].folds.is_empty(), "{motion:?} opened it");
        }

        // And back the other way, to the end of the line that is still on show.
        for motion in [Motion::Left, Motion::WordLeft] {
            state.views.get_mut(&tab).unwrap().set_cursor(after, false);
            state.apply(Action::MoveCursor { tab, motion, extend: false }, &workers);
            state.sync_folds();
            assert_eq!(state.views[&tab].cursor(), head_end, "{motion:?}");
            assert!(!state.views[&tab].folds.is_empty(), "{motion:?} opened it");
        }
    }

    /// A block that runs to the very end of the file — no trailing newline, so
    /// there is not even an empty line under it — has nothing after it to step
    /// out to, so the end of the document is the end of the line still on show.
    #[test]
    fn the_end_of_the_document_inside_a_fold_is_the_head_of_it() {
        let (workers, _rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/f.py")),
            Rope::from_str("def m():\n    one()\n    two()"),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        let head_end = state.docs[doc].line_range(0).1;
        state.apply(
            Action::Fold { tab, at: Some(0), how: tab::FoldOp::Fold },
            &workers,
        );
        assert!(!state.views[&tab].folds.is_empty());

        state.apply(
            Action::MoveCursor { tab, motion: Motion::DocEnd, extend: false },
            &workers,
        );
        state.sync_folds();
        assert_eq!(state.views[&tab].cursor(), head_end);
        assert!(!state.views[&tab].folds.is_empty(), "and it is still shut");
    }

    /// Arriving is not moving: a line asked for by name opens the fold hiding
    /// it, because a caret nobody can see is a caret typing into the dark.
    #[test]
    fn going_to_a_line_inside_a_fold_opens_it() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        state.apply(
            Action::Fold { tab, at: Some(at_line(&state, doc, 0)), how: tab::FoldOp::Fold },
            &workers,
        );
        state.apply(Action::GotoLine { tab, line: 2 }, &workers);
        state.sync_folds();
        assert!(state.views[&tab].folds.is_empty(), "the fold gave way");
        assert_eq!(state.docs[doc].line_of(state.views[&tab].cursor()), 2);
    }

    /// A window that does not fold has nothing folded: the preference and what
    /// is on screen cannot disagree, so turning it off shows everything and the
    /// commands stop making folds the gutter has no arrow to undo.
    #[test]
    fn turning_folding_off_shows_everything_again() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        let head = at_line(&state, doc, 0);
        state.apply(Action::Fold { tab, at: Some(head), how: tab::FoldOp::Fold }, &workers);
        assert!(!state.views[&tab].folds.is_empty());

        state.apply(Action::ToggleFolding, &workers);
        assert!(!state.views[&tab].prefs.folding(state.settings(), None));
        assert!(state.views[&tab].folds.is_empty(), "nothing is hidden any more");

        // And a chord makes no new ones while it is off.
        state.apply(Action::Fold { tab, at: Some(head), how: tab::FoldOp::Fold }, &workers);
        assert!(state.views[&tab].folds.is_empty());

        state.apply(Action::ToggleFolding, &workers);
        assert!(state.views[&tab].prefs.folding(state.settings(), None));
        state.apply(Action::Fold { tab, at: Some(head), how: tab::FoldOp::Fold }, &workers);
        assert_eq!(state.views[&tab].folds.heads(), vec![0], "and works again after");
    }

    /// A caret arriving inside a fold from somewhere else — a search hit, a
    /// definition jumped to — opens it, which is the whole of what `sync_folds`
    /// is for.
    #[test]
    fn arriving_inside_a_fold_opens_it() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        let head = at_line(&state, doc, 0);
        state.apply(
            Action::Fold { tab, at: Some(head), how: tab::FoldOp::Fold },
            &workers,
        );
        assert!(!state.views[&tab].folds.is_empty());
        let inside = at_line(&state, doc, 2) + 2;
        state.views.get_mut(&tab).unwrap().set_cursor(inside, false);
        state.sync_folds();
        assert!(
            state.views[&tab].folds.is_empty(),
            "the fold gave way to the caret"
        );
        assert_eq!(state.views[&tab].cursor(), inside);
    }

    /// Folding is a view's own — a clone of the tab folds what it likes — and
    /// typing in either of them moves both views' folds with the text.
    #[test]
    fn folds_belong_to_a_view_and_follow_the_text() {
        let (workers, _rx) = Workers::new();
        let (mut state, tab, doc) = folded_state();
        state.apply(Action::CloneTab(0), &workers);
        let other = state.active_tab_id().unwrap();
        assert_ne!(other, tab);

        state.apply(
            Action::Fold {
                tab,
                at: Some(at_line(&state, doc, 5)),
                how: tab::FoldOp::Fold,
            },
            &workers,
        );
        assert_eq!(state.views[&tab].folds.heads(), vec![5]);
        assert!(
            state.views[&other].folds.is_empty(),
            "the other view of the same rope folded nothing"
        );

        // A line typed in above the fold carries it down.
        state.views.get_mut(&other).unwrap().set_cursor(0, false);
        state.apply(
            Action::Edit { tab: other, op: EditOp::Insert("// a note\n".into()) },
            &workers,
        );
        state.sync_folds();
        assert_eq!(state.views[&tab].folds.heads(), vec![6]);
    }

    /// The caret is drawn where it can be seen, whatever the window's height
    /// and whichever way word wrap was last toggled.
    ///
    /// The horizontal scrollbar is overlaid on the bottom of the text rather
    /// than taking height from it, so the last row that *fits* is a row with a
    /// bar across it: a follow that counted that row parked the caret
    /// underneath it, which is the caret one row off screen as far as the eye
    /// is concerned. The heights are swept because whether the bar reaches
    /// into the last row at all depends on what the division left over.
    #[test]
    fn the_caret_is_never_parked_under_the_horizontal_scrollbar() {
        let (workers, _rx) = Workers::new();
        // The shipped settings: long documented comments above short entries,
        // which is what makes wrapping move the text so far.
        let text = std::fs::read_to_string("assets/settings/editor.json").unwrap();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/editor.json")),
            Rope::from_str(&text),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        let line = text
            .lines()
            .position(|l| l.contains("match_scan_limit"))
            .expect("the setting this is about");
        // The end of that line, which is where the caret is hardest to keep.
        let at = state.docs[doc].line_range(line).1 - 1;
        state.apply(Action::PlaceCursor { tab, pos: at, extend: false }, &workers);

        let settle = |state: &mut AppState, height: f32| {
            let mut drawn = (Vec::new(), Vec::new());
            // A view that has never been drawn learns its height, follows its
            // caret, and then holds still; four frames is well past that.
            for _ in 0..4 {
                let (carets, bars, actions) = painted(state, height);
                drawn = (carets, bars);
                for action in actions {
                    state.apply(action, &workers);
                }
            }
            drawn
        };

        for height in [560.0f32, 580.0, 600.0, 617.0, 640.0, 800.0] {
            for _ in 0..2 {
                // Back to the top, so the follow has to bring the caret in.
                state.views.get_mut(&tab).unwrap().scroll_y = 0.0;
                state.views.get_mut(&tab).unwrap().follow_cursor = true;
                let (carets, bars) = settle(&mut state, height);
                let wrap = state.views[&tab].prefs.word_wrap(state.settings(), None);
                let caret = *carets
                    .first()
                    .unwrap_or_else(|| panic!("no caret drawn at {height} (wrap {wrap})"));
                for bar in &bars {
                    assert!(
                        caret.bottom() <= bar.top(),
                        "the caret {caret:?} is under the scrollbar {bar:?} at {height} (wrap {wrap})"
                    );
                }
                state.apply(Action::ToggleWordWrap, &workers);
            }
        }
    }

    fn doc_of(state: &AppState, tab: TabId) -> DocId {
        state.views[&tab].doc
    }

    /// Closing the last tab of the last window is quitting, and it leaves the
    /// tab exactly where it is.
    ///
    /// The tab is what comes back: `session.json` is written on the way out
    /// from what is open, so a tab closed first is a tab that cannot be
    /// restored. This is the same gesture as the window's own close button,
    /// which has always left its tabs alone.
    #[test]
    fn closing_the_last_tab_quits_and_keeps_it() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;

        state.apply(Action::CloseTab(0), &w);
        assert!(state.should_quit, "the editor is going");
        assert_eq!(state.win().tabs.len(), 1, "and the tab is still there");
        assert!(state.docs.get(doc).is_some(), "so is the buffer");
        // Which is what the session about to be written says.
        assert_eq!(state.session().tabs.len(), 1);

        // Unsaved work is not a question here, because nothing is lost: the
        // session carries the text of a dirty buffer whole.
        let (mut state, w, tab) = with_a_file();
        state.apply(Action::Edit { tab, op: EditOp::Paste("x".into()) }, &w);
        assert!(state.docs[state.views[&tab].doc].is_dirty());
        state.apply(Action::CloseTab(0), &w);
        assert!(state.win().dialog.is_none(), "nothing to ask about");
        assert!(state.journal_due().is_ok(), "written down first");
        state.apply(Action::Journaled(Ok(())), &w);
        assert!(state.should_quit);
        assert_eq!(state.session().tabs[0].text.as_ref().map(|t| t.to_string()).as_deref(), Some("xfn main() {}\n"));

        // And with a tab beside it, closing one is closing one.
        let (mut state, w, _tab) = with_a_file();
        somewhere_else_to_look(&mut state);
        state.apply(Action::CloseTab(0), &w);
        assert!(!state.should_quit, "there is somewhere left to look");
        assert_eq!(state.win().tabs.len(), 1);
    }

    /// A second, empty tab behind the one a test is about, so that closing
    /// that one is closing a tab.
    ///
    /// The last tab of the last window is a different gesture — it is the
    /// editor going, and it deliberately leaves the tab open so the session
    /// brings it back (`closing_the_last_tab_quits_and_keeps_it`). A test
    /// about what closing a tab *does* has to be closing one, in a window
    /// that carries on afterwards so there is somewhere to look at what it
    /// left behind.
    ///
    /// Appended, so the tab under test keeps the index it had, and the
    /// keyboard put back on it.
    fn somewhere_else_to_look(state: &mut AppState) {
        let was = state.win().active_tab;
        state.open_blank();
        state.win_mut().active_tab = was;
    }

    /// The tenth rule, on the two questions the editor asks that are not a
    /// plain confirmation: what Enter does is never what loses the work.
    ///
    /// `Dialog::confirm` decides this for itself and `state/dialog.rs` pins
    /// that shape. These two build the buttons by hand and choose a `default`
    /// of their own, so the choice is theirs and nothing was checking it.
    /// Both are answers at index 0 — which is fine, and is exactly why the
    /// rule cannot be enforced by position alone: `Save` first is safe and
    /// `Delete` first would not be.
    #[test]
    fn enter_never_answers_a_question_by_losing_the_work() {
        let (mut state, w, tab) = with_a_file();
        state.apply(Action::Edit { tab, op: EditOp::Paste("unsaved".into()) }, &w);
        somewhere_else_to_look(&mut state);
        state.apply(Action::CloseTab(0), &w);

        let dialog = state.win().dialog.as_ref().expect("closing dirty work asks");
        assert_eq!(dialog.buttons[dialog.default].caption, "Save");
        assert_eq!(
            dialog.buttons[dialog.cancel].caption, "Cancel",
            "and Escape puts the question away without answering it"
        );
        assert_ne!(dialog.default, dialog.cancel, "Save is a real answer, not a dismissal");
        // The one that loses it is there, and is not what the keyboard starts
        // on: it takes a click or a Tab to reach.
        assert!(dialog.buttons.iter().any(|b| b.caption == "Don't Save"));
        assert_ne!(dialog.buttons[dialog.default].caption, "Don't Save");

        // Escape — which is the cancel button pressed — leaves the tab exactly
        // where it was, work and all.
        let cancel = state.win().dialog.as_ref().unwrap().cancel;
        state.apply(Action::AnswerDialog(cancel), &w);
        assert!(state.win().dialog.is_none());
        assert!(state.view(tab).is_some(), "Escape closed the tab it was asked about");
        assert!(state.docs[state.views[&tab].doc].is_dirty(), "and kept the work");

        // And the settings window's question, which is the same shape: the
        // preview is already in force everywhere, so Keep is the answer that
        // changes nothing and Discard is the one that puts it back.
        let (mut state, w, _tab) = with_a_file();
        state.open_settings();
        let id = state.win().id;
        state
            .win_by_mut(id)
            .and_then(|win| win.settings.as_mut())
            .expect("the settings window")
            .touched
            .insert((crate::state::settings_page::Group::Settings, "zoom".into()));
        state.close_window(id, &w);
        let dialog = state.win().dialog.as_ref().expect("closing it with changes asks");
        assert_eq!(dialog.buttons[dialog.default].caption, "Keep");
        assert!(dialog.buttons.iter().any(|b| b.caption == "Discard"));
        assert_ne!(dialog.buttons[dialog.default].caption, "Discard");
        assert_eq!(
            dialog.buttons[dialog.cancel].caption, "Cancel",
            "Escape leaves the window where it is"
        );
    }

    /// Announce a document whose project the disk has nothing to say about.
    fn announce(state: &mut AppState, doc: DocId, w: &Workers) {
        no_project(state, doc);
        state.notify_lsp_open(doc, w);
    }

    /// Known to be in no project, and nothing done about it.
    fn no_project(state: &mut AppState, doc: DocId) {
        let (path, language) = (state.docs[doc].path.clone().expect("a file"), state.docs[doc].language);
        known_project(state, path, language, None);
    }

    fn known_project(state: &mut AppState, path: PathBuf, language: Language, root: Root) {
        state.projects.insert((path, language), Found { root: Some(root), ..Found::default() });
    }

    /// The disk's answer about a document that is open.
    fn in_project(state: &mut AppState, doc: DocId, root: Root, w: &Workers) {
        let (path, language) = (state.docs[doc].path.clone().expect("a file"), state.docs[doc].language);
        state.projects.entry((path.clone(), language)).or_default();
        state.apply(Action::ProjectFound { path, language, root }, w);
    }

    /// The server a document would be announced to; for a language with none,
    /// one made up.
    fn server(state: &AppState, doc: DocId) -> crate::workers::lsp::Key {
        let doc = &state.docs[doc];
        let root = state.served_root(doc);
        let of = |language| crate::workers::lsp::key_of(language, &root);
        of(doc.language).or_else(|| of(Language::Rust)).expect("rust has one")
    }

    fn with_a_file() -> (AppState, Workers, TabId) {
        let (workers, _rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            // Its own name: two of the tests built on this one save, and a
            // name ten of them share is a file two threads write at once.
            Some(crate::testing::temp_path("does-not-need-to-exist.rs")),
            Rope::from_str("fn main() {}\n"),
        ));
        state.open_doc_tab(doc);
        no_project(&mut state, doc);
        let tab = state.active_tab_id().unwrap();
        (state, workers, tab)
    }

    fn typed_into(state: &mut AppState, w: &Workers, tab: TabId) {
        state.apply(Action::Edit { tab, op: EditOp::Insert("x".into()) }, w);
    }

    /// Closing one tab leaves the one being read where it is.
    #[test]
    fn closing_a_tab_behind_leaves_the_one_in_front() {
        let (mut state, w, _) = with_a_file();
        state.open_blank();
        state.open_blank();
        let front = state.active_tab_id();
        state.apply(Action::CloseTab(0), &w);
        assert_eq!(state.active_tab_id(), front);
        // The one in front closing brings its neighbour forward.
        state.apply(Action::CloseTab(1), &w);
        assert!(state.active_tab_id().is_some());
    }

    /// Two tabs of one file each keep the work of the other, until both go.
    #[test]
    fn closing_every_tab_asks_about_a_file_open_twice() {
        let (mut state, w, tab) = with_a_file();
        typed_into(&mut state, &w, tab);
        state.apply(Action::CloneTab(0), &w);
        state.apply(Action::CloseAllTabs, &w);
        let asked = state.win().dialog.as_ref().expect("closed without a word");
        assert_eq!(asked.paths.len(), 1, "one file, named once: {:?}", asked.paths);
        assert_eq!(state.win().tabs.len(), 2);
    }

    /// A file saved over one that is open: the tabs of the other show it.
    #[test]
    fn a_tab_of_a_file_replaced_by_another_shows_what_replaced_it() {
        let (mut state, w, first) = with_a_file();
        let there = crate::testing::temp_path("replaced.rs");
        let doc = state.docs.insert(Document::new(Some(there.clone()), Rope::from_str("other\n")));
        state.open_doc_tab(doc);
        let from = state.doc_of(first).and_then(|d| d.path.clone()).unwrap();
        state.apply(Action::PathMoved { from, to: there }, &w);
        for tab in &state.win().tabs {
            let cx = crate::ui::Ctx { state: &state, tab: Some(tab.id), is_active_tab: false };
            assert!(tab.content.title(&cx).ends_with("replaced.rs"), "{}", tab.content.title(&cx));
        }
    }

    /// The offsets a wheel writes over follow the text above them.
    #[test]
    fn a_colour_being_picked_is_written_where_it_has_moved_to() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str("a\n#ff0000\n");
        state.win_mut().picker = Some(crate::state::popup::ColorPick {
            view: tab,
            rgba: [255, 0, 0, 255],
            pointer: None,
            target: PickTarget::Text { doc, start: 2, end: 9, notation: Some(crate::syntax::color::Notation::Hex { digits: 6, upper: false }) },
        });
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret::at(0)]);
        typed_into(&mut state, &w, tab);
        state.apply(Action::ColorPicked { rgba: [0, 255, 0, 255] }, &w);
        assert_eq!(state.docs[doc].text.to_string().lines().next(), Some("xa"));
        assert_eq!(state.docs[doc].text.to_string().lines().count(), 2);
    }

    /// Opening a file from the tree, by whatever route, takes the keyboard to
    /// it: left in the tree, the next Ctrl+V pastes files into the project.
    #[test]
    fn opening_a_file_takes_the_keyboard_out_of_the_tree() {
        let (mut state, w, tab) = with_a_file();
        let path = state.doc_of(tab).and_then(|doc| doc.path.clone()).unwrap();
        state.apply(Action::FocusPane(Pane::Sidebar), &w);
        assert!(state.tree_has_keyboard());
        state.apply(Action::OpenPaths(vec![path]), &w);
        assert!(!state.tree_has_keyboard(), "a double click left the keyboard in the tree");

        state.apply(Action::FocusPane(Pane::Sidebar), &w);
        state.apply(Action::NewFile, &w);
        assert!(!state.tree_has_keyboard(), "a new file left the keyboard in the tree");
    }

    /// A paste into the tree names what it brings and waits to be told; Enter
    /// is Cancel, and a cancelled cut is still a cut.
    #[test]
    fn a_paste_into_the_tree_asks_first() {
        let (mut state, w, _tab) = with_a_file();
        let from = PathBuf::from("/elsewhere/a.rs");
        state.cut = vec![from.clone()];
        state.apply(
            Action::PastePaths {
                cut: true,
                items: vec![(from.clone(), PathBuf::from("/project/a.rs"))],
                conflicts: Vec::new(),
                confirmed: false,
            },
            &w,
        );
        let dialog = state.win().dialog.as_ref().expect("it pasted without asking");
        assert_eq!(dialog.paths, [from.display().to_string()]);
        assert_eq!(dialog.default, dialog.cancel, "Enter pastes");
        let cancel = dialog.cancel;
        state.apply(Action::AnswerDialog(cancel), &w);
        assert!(state.win().dialog.is_none());
        assert!(state.is_cut(&from), "a cancelled paste spent the cut");
    }

    /// The report is about a mark that is there: asking for one where the
    /// checker said nothing opens nothing, and Escape answers the report
    /// before it answers anything else.
    #[test]
    fn a_report_needs_something_to_report() {
        use crate::keymap::command::{Command, Target};
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;

        let ask = |at: usize| Action::ShowReport {
            view: tab,
            at,
            pointer: None,
        };
        state.apply(ask(3), &w);
        assert!(state.win().report.is_none(), "a report about nothing");

        let version = state.docs[doc].version;
        state.docs[doc].corrections.accept(
            version,
            vec![crate::state::document::Correction {
                line: 0,
                start_u16: 3,
                end_line: 0,
                end_u16: 7,
                message: "Possible spelling mistake found.".into(),
                short: "Spelling".into(),
                replacements: vec!["main".into()],
                rule: "MORFOLOGIK_RULE_EN_US".into(),
                category: "TYPOS".into(),
                misspelling: true,
                text: "main".into(),
                language: "en-US".into(),
            }],
        );
        state.apply(ask(4), &w);
        assert_eq!(state.win().report.as_ref().map(|r| r.at), Some(4));

        // Escape is `close_popup`, and the report is the innermost thing up.
        let close = Command::ClosePopup { all: false }
            .to_action_for(&state, &Target::None)
            .expect("escape resolves to closing the report");
        assert!(matches!(close, Action::CloseReport));
        state.apply(close, &w);
        assert!(state.win().report.is_none());

        // And answering it puts it away: the question has been answered.
        state.apply(ask(4), &w);
        state.apply(Action::IgnoreWord { view: tab, at: 4 }, &w);
        assert!(state.win().report.is_none());
        assert!(state.language_tool.ignores_word("main"));
    }

    /// A scheme that cannot be read says so when it arrives, though nobody
    /// chose it just now: a hand-edited name or file with a mistake in it.
    #[test]
    fn a_scheme_that_cannot_be_read_says_so_when_it_arrives() {
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let mut settings = state.settings().clone();
        settings.color_scheme = "no such scheme".to_string();
        state.apply_settings(settings);
        read_user_files(&mut state, &w, &rx);
        assert!(state.win().status.starts_with("color scheme: no color scheme called"), "{}", state.win().status);
    }

    /// Schemes walked past faster than they are read are not queued: one is
    /// read at a time, the ones asked for meanwhile collapse into the last, and
    /// the one read for a question nobody is asking any more is not put on.
    #[test]
    fn schemes_walked_past_are_read_once_and_the_last_wins() {
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::OpenPalette(palette::Kind::ColorScheme), &w);
        let rev = state.scheme_rev;
        state.apply(Action::PreviewColorScheme("Nord".to_string()), &w);
        state.sync_scheme(&w);
        for name in ["Dracula", "gruvbox-dark", "TwoDark"] {
            state.apply(Action::PreviewColorScheme(name.to_string()), &w);
            state.sync_scheme(&w);
        }
        read_user_files(&mut state, &w, &rx);
        assert_eq!(state.scheme.name, "TwoDark");
        assert_eq!(state.scheme_rev, rev + 2, "Nord, then the last one asked for, and nothing between");
    }

    /// Walking the colour palette shows you each scheme on the file you are
    /// reading; dismissing it puts back the one you came in with. The whole
    /// point of the list is that a scheme cannot be judged by its name, and the
    /// half that makes previewing safe is that nothing is written until Enter.
    #[test]
    fn the_colour_palette_shows_a_scheme_before_it_is_chosen() {
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let original = state.settings().color_scheme.clone();
        // A second window, working on another file type: what a scheme does to
        // *that* is half of what is being looked at, and a scheme is the
        // editor's, so both show it.
        state.apply(Action::NewWindow, &w);
        state.apply(Action::OpenPalette(palette::Kind::ColorScheme), &w);
        assert!(pump(&mut state, &w, &rx, |s| s.win().palette.is_some()), "the list arrives");
        let was = state.scheme.name.clone();

        // Landing on a row is that scheme on screen, and nothing in the
        // settings: `editor.json` never hears about it.
        state.apply(Action::PreviewColorScheme("Nord".to_string()), &w);
        read_user_files(&mut state, &w, &rx);
        assert_ne!(state.scheme.name, was, "the palette shows Nord");
        assert_eq!(state.settings().color_scheme, original, "and nothing was kept");

        // Escape, a click past it, anything that closes it unanswered: back to
        // the scheme the settings name.
        state.apply(Action::ClosePalette, &w);
        read_user_files(&mut state, &w, &rx);
        assert_eq!(state.scheme.name, was, "the scheme it opened on is back");
        assert_eq!(state.settings().color_scheme, original);

        // Answering it keeps what was being shown, and writes it, which is
        // what makes it survive a restart.
        state.apply(Action::OpenPalette(palette::Kind::ColorScheme), &w);
        state.apply(Action::PreviewColorScheme("Nord".to_string()), &w);
        state.apply(Action::SetColorScheme("Nord".to_string()), &w);
        read_user_files(&mut state, &w, &rx);
        // The list it asked for arrives after the answer, and opens nothing.
        std::thread::sleep(std::time::Duration::from_millis(200));
        while let Ok(action) = rx.try_recv() {
            state.apply(action, &w);
        }
        assert!(state.win().palette.is_none());
        assert_eq!(state.settings().color_scheme, "Nord");
        assert_eq!(state.win().status, "color scheme: Nord", "and says so once it is read");
        assert_eq!(state.scheme.name, "Nord");
    }

    /// Text the editor made is one tab, however many times it is asked for:
    /// the answer has not changed, and a second copy of it is a second tab to
    /// close. The habit the fourth rule describes, for a buffer with no file
    /// under it.
    #[test]
    fn asking_twice_for_the_same_answer_lands_in_the_same_tab() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let show = || Action::ShowText {
            label: "Acknowledgements".to_string(),
            text: "whose the syntaxes are".to_string(),
            syntax: Some(std::sync::Arc::from("Markdown")),
        };
        state.apply(show(), &w);
        let first = state.active_tab_id().expect("a tab");
        assert_eq!(state.win().tabs.len(), 1);

        // Somewhere else, and then asked again.
        state.apply(Action::NewFile, &w);
        assert_eq!(state.win().tabs.len(), 2);
        state.apply(show(), &w);
        assert_eq!(state.win().tabs.len(), 2, "a second copy was opened");
        assert_eq!(state.active_tab_id(), Some(first), "not the one already open");
    }

    /// A map arrives saying what each run of text *is*; the window says what
    /// that comes to. The two meet when the map lands, never while painting —
    /// so a map with no column for the colours in force is the bug this
    /// guards: the text would be drawn in the plain foreground, and a whole
    /// file would look uncoloured.
    #[test]
    fn a_map_is_coloured_for_the_window_the_moment_it_arrives() {
        use crate::syntax::{HighlightMap, Span};
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(crate::testing::temp_root().join("does-not-need-to-exist.rs")),
            Rope::from_str("fn main() {}\n"),
        ));
        state.open_doc_tab(doc);
        let stack = |text: &str| -> Box<[syntect::parsing::Scope]> {
            Box::from(text.parse::<syntect::parsing::ScopeStack>().unwrap().as_slice())
        };
        let version = state.docs[doc].version;
        let map = HighlightMap {
            first: 0,
            lines: vec![Box::from(vec![Span { start: 0, end: 2, scope: 1 }])],
            stacks: vec![stack("source.rust"), stack("source.rust keyword")],
            ..Default::default()
        };
        state.apply(
            Action::Highlights { doc, version, syntax: None, rules: None, map, done: true },
            &w,
        );

        let key = state.scheme.key;
        let colors = state.docs[doc]
            .highlights
            .get()
            .and_then(|map| map.palette(key))
            .expect("the editor's colours reached the map")
            .to_vec();
        assert_eq!(colors.len(), 2);
        assert_ne!(colors[0], colors[1], "a keyword is not plain text");

        // And picking a different scheme is a different set of colours for
        // the same map: the text did not change, so it is not read again.
        state.apply(Action::SetColorScheme("Nord".to_string()), &w);
        read_user_files(&mut state, &w, &rx);
        let nord = state.scheme.key;
        assert_ne!(nord, key, "a different scheme is a different palette");
        let after = state.docs[doc]
            .highlights
            .get()
            .and_then(|map| map.palette(nord))
            .expect("the new colours reached the map")
            .to_vec();
        assert_ne!(after, colors, "Nord is not One Dark");
        // The column for the scheme that is gone goes with it.
        assert!(
            state.docs[doc]
                .highlights
                .get()
                .and_then(|map| map.palette(key))
                .is_none(),
            "the colours before last are still being held"
        );
    }

    /// The wheel writes in the notation that was there, and follows the value
    /// as it changes length: `#f80` picked to a colour with no short form is
    /// three characters longer, and the next turn of the wheel has to land on
    /// the value that is there now.
    #[test]
    fn a_picked_colour_keeps_its_notation_and_takes_its_range_with_it() {
        use crate::keymap::command::{Command, Target};
        let (workers, _rx) = Workers::new();
        let w = workers;
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(crate::testing::temp_root().join("does-not-need-to-exist.css")),
            Rope::from_str("a { color: #f80; }\n"),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();

        // The colours are the colourer's answer, which is a worker away — so
        // the map is handed over here the way a reply would hand it over.
        let version = state.docs[doc].version;
        state.docs[doc].highlights.accept(
            version,
            crate::syntax::HighlightMap {
                first: 0,
                lines: vec![Box::from(Vec::new())],
                prose: Vec::new(),
                colors: vec![crate::syntax::Colored {
                    line: 0,
                    start: 11,
                    end: 15,
                    value: crate::syntax::color::parse("#f80").expect("a colour"),
                }],
                ..Default::default()
            },
        );

        state.apply(
            Action::PickColor { view: tab, at: 12, pointer: None },
            &w,
        );
        let pick = state.win().picker.clone().expect("the wheel opened on the value");
        assert!(matches!(pick.target, PickTarget::Text { start: 11, end: 15, .. }));

        // A colour the short form can still say stays short.
        state.apply(Action::ColorPicked { rgba: [255, 255, 255, 255] }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "a { color: #fff; }\n");

        // And one it cannot grows — with the range moving to match, which is
        // what the next turn of the wheel writes over.
        state.apply(Action::ColorPicked { rgba: [1, 2, 3, 255] }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "a { color: #010203; }\n");
        let pick = state.win().picker.clone().expect("still picking");
        assert!(matches!(pick.target, PickTarget::Text { start: 11, end: 18, .. }));

        // The whole drag is one undo, not one per turn of the wheel.
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "a { color: #f80; }\n");

        // Escape answers the wheel before it answers anything else.
        state.apply(Action::Redo { tab }, &w);
        let close = Command::ClosePopup { all: false }
            .to_action_for(&state, &Target::None)
            .expect("escape resolves to closing the picker");
        assert!(matches!(close, Action::ClosePicker));
        state.apply(close, &w);
        assert!(state.win().picker.is_none());

        // And closing it ends the run. A wheel opened again is another drag,
        // however soon after: two colours picked at two sittings are two
        // steps, where the turns within one sitting were one.
        let version = state.docs[doc].version;
        state.docs[doc].highlights.accept(
            version,
            crate::syntax::HighlightMap {
                first: 0,
                lines: vec![Box::from(Vec::new())],
                prose: Vec::new(),
                colors: vec![crate::syntax::Colored {
                    line: 0,
                    start: 11,
                    end: 18,
                    value: crate::syntax::color::parse("#010203").expect("a colour"),
                }],
                ..Default::default()
            },
        );
        state.apply(
            Action::PickColor { view: tab, at: 12, pointer: None },
            &w,
        );
        assert!(state.win().picker.is_some(), "the wheel opened again");
        state.apply(Action::ColorPicked { rgba: [9, 9, 9, 255] }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "a { color: #090909; }\n");
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(
            state.docs[doc].text.to_string(),
            "a { color: #010203; }\n",
            "back to where the first drag left it, not past it"
        );
    }

    /// The scroll position is a whole row — a view parked on a fraction of one
    /// draws every glyph half a pixel off the grid it was hinted for. Smooth
    /// scrolling is the one thing that has to land between rows, so it is the
    /// one case where the fraction is kept, and turning it back off puts the
    /// view back on a row rather than leaving it stranded between two.
    #[test]
    fn only_a_glide_may_park_between_two_rows() {
        let (workers, _rx) = Workers::new();
        let w = workers;
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(crate::testing::temp_root().join("does-not-need-to-exist.rs")),
            Rope::from_str(&"x\n".repeat(200)),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::ScrollTo { tab, y: 3.4, x: 0.0, follow: false }, &w);
        assert_eq!(state.views[&tab].scroll_y, 3.0, "a scroll lands on a row");

        state.apply(Action::ToggleSmoothScrolling, &w);
        state.apply(Action::ScrollTo { tab, y: 3.4, x: 0.0, follow: false }, &w);
        assert_eq!(
            state.views[&tab].scroll_y, 3.4,
            "a glide is the walk to a row, and every frame of it is between two"
        );

        state.apply(Action::ToggleSmoothScrolling, &w);
        assert_eq!(
            state.views[&tab].scroll_y, 3.0,
            "and turning it off is not a view left stranded on a fraction"
        );
    }

    /// A wheel notch is worth rows, and with wrap on a line is several of
    /// them: scrolling a wrapped view walks into a line rather than jumping
    /// over the whole of it.
    #[test]
    fn a_wrapped_view_scrolls_by_the_row() {
        let (workers, _rx) = Workers::new();
        let w = workers;
        let mut state = AppState::default();
        // Ten lines, each of them four rows wide at the width below.
        let doc = state.docs.insert(Document::new(
            Some(crate::testing::temp_root().join("does-not-need-to-exist.md")),
            Rope::from_str(&"abcdefgh
".repeat(10)),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        {
            let view = state.views.get_mut(&tab).unwrap();
            view.prefs.word_wrap = Some(true);
            // What the widget reports once it has laid the view out: two
            // columns of text and four rows of window, so every line is four
            // rows and the view holds one of them.
            view.cols = 2;
            view.rows = 4;
            view.tail = 9.0;
        }
        // Three rows down is still inside the first line — which is the whole
        // of the complaint this answers: it used to be three lines down.
        state.apply(Action::Scroll { tab, dx: 0.0, dy: 3.0 }, &w);
        assert_eq!(
            (state.views[&tab].scroll_y, state.views[&tab].scroll_row),
            (0.0, 3),
            "three rows into the first line, not three lines down"
        );
        // One more crosses into the next line, at its first row.
        state.apply(Action::Scroll { tab, dx: 0.0, dy: 1.0 }, &w);
        assert_eq!(
            (state.views[&tab].scroll_y, state.views[&tab].scroll_row),
            (1.0, 0)
        );
        // And back up by the same rows, to exactly where it started.
        state.apply(Action::Scroll { tab, dx: 0.0, dy: -4.0 }, &w);
        assert_eq!(
            (state.views[&tab].scroll_y, state.views[&tab].scroll_row),
            (0.0, 0)
        );
        // A scroll aimed at a line — the rail, a jump, the caret — starts at
        // the top of it, whatever row the view was parked on.
        state.apply(Action::Scroll { tab, dx: 0.0, dy: 2.0 }, &w);
        assert_eq!(state.views[&tab].scroll_row, 2);
        state.apply(Action::ScrollTo { tab, y: 5.0, x: 0.0, follow: false }, &w);
        assert_eq!(
            (state.views[&tab].scroll_y, state.views[&tab].scroll_row),
            (5.0, 0)
        );
        // Part way through a line is a row of it: the rail moving through a
        // line rather than jumping from the top of one to the next.
        state.apply(Action::ScrollTo { tab, y: 5.5, x: 0.0, follow: false }, &w);
        assert_eq!(
            (state.views[&tab].scroll_y, state.views[&tab].scroll_row),
            (5.0, 2)
        );
        // And past the end is clamped as a pair, the way the wheel is.
        state.apply(Action::ScrollTo { tab, y: 10.0, x: 0.0, follow: false }, &w);
        assert_eq!(
            (state.views[&tab].scroll_y, state.views[&tab].scroll_row),
            (9.0, 3)
        );
        // Scrolling past the end stops with the end of the file halfway down
        // the window: two of the four rows are text — the last row of the
        // tenth line and the eleventh the trailing newline makes — and two
        // are the blank the preference is for.
        state.apply(Action::Scroll { tab, dx: 0.0, dy: 500.0 }, &w);
        assert_eq!(
            (state.views[&tab].scroll_y, state.views[&tab].scroll_row),
            (9.0, 3)
        );
        // With it off, the end of the file is the last row at the *bottom* —
        // which is a row inside the last long line rather than the top of it,
        // and reaching it is what a scroll counted in lines could not do.
        state.settings_mut().scroll_past_end = false;
        state.apply(Action::Scroll { tab, dx: 0.0, dy: 500.0 }, &w);
        assert_eq!(
            (state.views[&tab].scroll_y, state.views[&tab].scroll_row),
            (9.0, 1),
            "the last four rows are the last line's, from its second"
        );
    }

    /// A scroll that does not scroll leaves the report alone.
    ///
    /// Every click asks the view to follow the caret, and the view answers
    /// with the offsets it already has. That request used to take the report
    /// down, which meant a click on a mark opened a box that was gone the
    /// frame after — before it had been drawn once.
    #[test]
    fn a_scroll_that_moves_nothing_leaves_the_report_up() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let version = state.docs[doc].version;
        state.docs[doc].corrections.accept(
            version,
            vec![crate::state::document::Correction {
                line: 0,
                start_u16: 3,
                end_line: 0,
                end_u16: 7,
                message: "Possible spelling mistake found.".into(),
                short: "Spelling".into(),
                replacements: vec!["main".into()],
                rule: "MORFOLOGIK_RULE_EN_US".into(),
                category: "TYPOS".into(),
                misspelling: true,
                text: "main".into(),
                language: "en-US".into(),
            }],
        );
        let ask = Action::ShowReport {
            view: tab,
            at: 4,
            pointer: Some((10.0, 10.0)),
        };
        state.apply(ask, &w);
        assert!(state.win().report.is_some());

        // What "follow the caret" comes to when the caret is already on
        // screen: the offsets the view is at.
        let (y, x) = (state.views[&tab].scroll_y, state.views[&tab].scroll_x);
        state.apply(Action::ScrollTo { tab, y, x, follow: false }, &w);
        assert!(state.win().report.is_some(), "a scroll to where it already is");
        state.apply(Action::Scroll { tab, dx: 0.0, dy: 0.0 }, &w);
        assert!(state.win().report.is_some(), "a wheel that moved nothing");

        // And one that does move the text still takes it down: the box would
        // be pointing at whatever slid into that place.
        state.apply(Action::Scroll { tab, dx: 3.0, dy: 0.0 }, &w);
        assert!(state.win().report.is_none(), "the text moved under it");
    }

    /// Typing takes the report down: the word it is about has just been
    /// edited, so the box is asking about text that is no longer there. The
    /// same reason a scroll takes it down — the text moved under it.
    #[test]
    fn typing_takes_the_report_down() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let version = state.docs[doc].version;
        state.docs[doc].corrections.accept(
            version,
            vec![crate::state::document::Correction {
                line: 0,
                start_u16: 3,
                end_line: 0,
                end_u16: 7,
                message: "Possible spelling mistake found.".into(),
                short: "Spelling".into(),
                replacements: vec!["main".into()],
                rule: "MORFOLOGIK_RULE_EN_US".into(),
                category: "TYPOS".into(),
                misspelling: true,
                text: "main".into(),
                language: "en-US".into(),
            }],
        );
        state.apply(
            Action::ShowReport { view: tab, at: 4, pointer: None },
            &w,
        );
        assert!(state.win().report.is_some());
        state.apply(
            Action::Edit { tab, op: EditOp::Insert("x".into()) },
            &w,
        );
        assert!(state.win().report.is_none(), "typed under the box");
    }

    /// A popup points at a character; scrolling takes that character away, so
    /// the popup goes with it rather than sliding into the corner of the view
    /// as a box about a word nobody can see.
    #[test]
    fn scrolling_takes_the_popup_down() {
        let (workers, _rx) = Workers::new();
        let w = workers;
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(crate::testing::temp_root().join("does-not-need-to-exist.rs")),
            Rope::from_str(&"x\n".repeat(200)),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        let request = ask(&mut state, tab, Ask::Hover);
        state.apply(
            Action::LspReply { request, reply: LspReply::Hover("what it is".into()) },
            &w,
        );
        assert_eq!(state.win().popups.len(), 1, "the hover is up");

        state.apply(Action::Scroll { tab, dx: 0.0, dy: 0.0 }, &w);
        assert_eq!(state.win().popups.len(), 1, "a wheel that moved nothing");

        state.apply(Action::Scroll { tab, dx: 0.0, dy: 3.0 }, &w);
        assert!(state.win().popups.is_empty(), "the text moved under it");
    }

    /// Up on the first line is not a keystroke that does nothing: there is no
    /// row above it, so the caret goes to the start of the document.
    #[test]
    fn up_on_the_first_line_lands_at_column_zero() {
        let (mut state, w, tab) = with_a_file();
        state.apply(Action::PlaceCursor { tab, pos: 5, extend: false }, &w);
        state.apply(
            Action::MoveCursor { tab, motion: Motion::Up, extend: false },
            &w,
        );
        assert_eq!(state.views[&tab].cursor(), 0, "nowhere up but the start");
    }

    /// And the same the other way: Down on the last line has no row below it,
    /// so the caret goes to the end of the document rather than sitting there.
    /// Wrapped or not — the last visual row of the last line is the same row.
    #[test]
    fn down_on_the_last_line_lands_at_the_end() {
        let (workers, _rx) = Workers::new();
        for cols in [0usize, 10] {
            let mut state = AppState::default();
            let text = "first
aaaa bbbb cccc dddd";
            let doc = state.docs.insert(Document::new(None, Rope::from_str(text)));
            state.open_doc_tab(doc);
            let tab = state.active_tab_id().unwrap();
            let len = state.docs[doc].len_chars();
            {
                let view = state.views.get_mut(&tab).unwrap();
                view.prefs.word_wrap = Some(cols > 0);
                view.cols = cols;
                // On the last row, a column short of the end.
                view.set_cursor(len - 2, false);
            }
            state.apply(
                Action::MoveCursor { tab, motion: Motion::Down, extend: false },
                &workers,
            );
            assert_eq!(
                state.views[&tab].cursor(),
                len,
                "cols {cols}: nowhere down but the end"
            );
        }
    }

    /// Ignoring one word takes one mark off the screen and leaves the rest of
    /// them, and the colours under them, exactly where they were.
    ///
    /// The button used to drop every answer in every open document and every
    /// colour with them, so a click meant to silence one word blanked the
    /// window and filled it in again a round trip later.
    #[test]
    fn ignoring_a_word_takes_its_own_mark_and_no_others() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let version = state.docs[doc].version;
        let mark = |start: usize, end: usize, text: &str, rule: &str| {
            crate::state::document::Correction {
                line: 0,
                start_u16: start,
                end_line: 0,
                end_u16: end,
                message: String::new(),
                short: String::new(),
                replacements: vec!["main".into()],
                rule: rule.into(),
                category: "TYPOS".into(),
                misspelling: true,
                text: text.into(),
                language: "en-US".into(),
            }
        };
        state.docs[doc].corrections.accept(
            version,
            vec![
                mark(3, 7, "main", "MORFOLOGIK_RULE_EN_US"),
                mark(8, 10, "fn", "MORFOLOGIK_RULE_EN_US"),
                mark(11, 12, "x", "PROPER_NOUNS"),
            ],
        );

        state.apply(Action::IgnoreWord { view: tab, at: 4 }, &w);
        let left = state.docs[doc].corrections.get().expect("still marks to draw");
        assert_eq!(
            left.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
            ["fn", "x"],
            "the word that was ignored, and only it",
        );

        // A rule is the same question about a different column of the answer.
        state.apply(Action::IgnoreRule { view: tab, at: 11 }, &w);
        let left = state.docs[doc].corrections.get().expect("still marks to draw");
        assert_eq!(
            left.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
            ["fn"],
        );
    }

    /// A file of code is not checked unless somebody named its syntax, and the
    /// marks go the moment they do the naming in reverse. The question is put
    /// to the syntax that *coloured* the document — what the status bar shows
    /// — so a file whose syntax was overruled by hand answers as the syntax it
    /// is being read as.
    #[test]
    fn a_syntax_nobody_named_is_not_checked() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].syntax = Some(std::sync::Arc::from("Rust"));
        assert!(
            !state.language_tool.checks_syntax(Some("Rust")),
            "code is not prose until somebody says it is"
        );
        assert!(
            state.language_tool.checks_syntax(Some("Markdown")),
            "and a document is, out of the box"
        );

        // Named: files of this syntax are read from here on.
        let mut config = (*state.language_tool).clone();
        config.toggle_syntax("Rust");
        state.set_language_tool(config, &w);
        assert!(state.language_tool.checks_syntax(Some("Rust")));

        // A mark from that reading, and the same entry taken away again: the
        // complaint is about text nobody is checking any more, which is the
        // stale answer this editor does not keep.
        let version = state.docs[doc].version;
        state.docs[doc].corrections.accept(
            version,
            vec![crate::state::document::Correction {
                line: 0,
                start_u16: 3,
                end_u16: 7,
                end_line: 0,
                message: String::new(),
                short: String::new(),
                replacements: Vec::new(),
                rule: "MORFOLOGIK_RULE_EN_US".into(),
                category: "TYPOS".into(),
                misspelling: true,
                text: "main".into(),
                language: "en-US".into(),
            }],
        );
        let mut config = (*state.language_tool).clone();
        config.toggle_syntax("Rust");
        state.set_language_tool(config, &w);
        assert!(!state.language_tool.checks_syntax(Some("Rust")));
        assert!(
            state.docs[doc].corrections.get().is_none_or(|marks| marks.is_empty()),
            "the marks go with the switch",
        );
    }

    /// The scope wheel recolours the innermost scope in place, and the rule is
    /// the scheme's overrides' to write — not the document's.
    /// A colour picked on a scheme as shipped goes into its customization, and
    /// the setting follows it there: the change is what is on screen.
    #[test]
    fn a_colour_picked_on_the_original_switches_to_the_customized_scheme() {
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let mut settings = state.settings().clone();
        settings.color_scheme = "Nord (original)".to_string();
        state.apply_settings(settings);
        read_user_files(&mut state, &w, &rx);
        assert_eq!(state.scheme.name, "Nord (original)");
        state.win_mut().picker = Some(crate::state::popup::ColorPick {
            view: TabId(0),
            rgba: [0, 0, 0, 255],
            pointer: None,
            target: PickTarget::Scope { scope: std::sync::Arc::from("string"), at: 0 },
        });
        state.apply(Action::ColorPicked { rgba: [1, 2, 3, 255] }, &w);
        assert_eq!(state.scheme.name, "Nord");
        assert_eq!(state.settings().color_scheme, "Nord");
        assert!(state.unwritten_user_files().contains(&crate::user::UserFile::ColorScheme));
    }

    #[test]
    fn the_scope_wheel_writes_a_rule_for_the_innermost_scope() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let version = state.docs[doc].version;
        let text = state.docs[doc].text.to_string();
        let scopes: Vec<String> = vec!["source.rust".into(), "keyword.other.fn.rust".into()];
        state.apply(
            Action::ScopeAt {
                doc,
                version,
                view: tab,
                at: 0,
                syntax: None,
                scopes: scopes.clone(),
                ask: crate::state::action::ScopeAsk::PickColor,
            },
            &w,
        );
        let pick = state.win().picker.clone().expect("the wheel opened on the scope");
        assert!(matches!(&pick.target, PickTarget::Scope { scope, at: 0 } if &**scope == "keyword.other.fn.rust"));

        state.apply(Action::ColorPicked { rgba: [1, 2, 3, 255] }, &w);
        state.apply(Action::ColorPicked { rgba: [4, 5, 6, 255] }, &w);
        let stack: Vec<syntect::parsing::Scope> =
            scopes.iter().map(|s| syntect::parsing::Scope::new(s).expect("a scope")).collect();
        assert_eq!(state.scheme.of_scopes(&stack).fg, egui::Color32::from_rgb(4, 5, 6));
        // One rule however long the drag, and it is on its way to the file.
        assert_eq!(state.scheme.custom.rules.len(), 1);
        assert!(state.unwritten_user_files().contains(&crate::user::UserFile::ColorScheme));
        assert_eq!(state.docs[doc].text.to_string(), text, "the document is not touched");
        // Answered after the text moved on, it opens nothing.
        state.apply(Action::ClosePicker, &w);
        state.apply(
            Action::ScopeAt {
                doc,
                version: version + 1,
                view: tab,
                at: 0,
                syntax: None,
                scopes,
                ask: crate::state::action::ScopeAsk::PickColor,
            },
            &w,
        );
        assert!(state.win().picker.is_none());
    }

    /// The stack the colourer answers with is held by the report that asked
    /// for it, and the term the user picks out of it is the term written into
    /// `skip_scopes` — not one worked out from the stack behind their back.
    #[test]
    fn the_scope_menu_writes_the_term_that_was_picked() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let version = state.docs[doc].version;
        state.docs[doc].corrections.accept(
            version,
            vec![crate::state::document::Correction {
                line: 0,
                start_u16: 3,
                end_u16: 7,
                end_line: 0,
                message: String::new(),
                short: String::new(),
                replacements: Vec::new(),
                rule: "MORFOLOGIK_RULE_EN_US".into(),
                category: "TYPOS".into(),
                misspelling: true,
                text: "main".into(),
                language: "en-US".into(),
            }],
        );
        state.apply(Action::ShowReport { view: tab, at: 4, pointer: None }, &w);
        assert!(state.win().report.is_some(), "a report about a mark");

        // What the colourer would answer, which the report holds so its menu
        // can be filled on the frame the click opens it.
        state.apply(
            Action::ScopeAt {
                doc,
                version,
                view: tab,
                at: 4,
                syntax: None,
                scopes: vec!["source.rust".into(), "comment.line.documentation.rust".into()],
                ask: crate::state::action::ScopeAsk::ProseScopes,
            },
            &w,
        );
        assert_eq!(
            state.win().report.as_ref().map(|r| r.scopes.len()),
            Some(2),
            "the stack is with the report that asked",
        );

        state.apply(
            Action::SkipScopeTerm { term: "comment.line.documentation".into() },
            &w,
        );
        assert!(state.win().report.is_none(), "answered, so the box goes");
        assert!(
            state.language_tool.skips_scope("comment.line.documentation"),
            "the term that was clicked, written as it was read",
        );
    }

    /// A jump within a file is a place to come back to, and a step is not:
    /// back would look like nothing happened if every arrow key were a place.
    #[test]
    fn back_returns_from_a_jump_and_ignores_a_step() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str(&"line\n".repeat(200));
        let line = |state: &AppState, n: usize| state.docs[doc].line_range(n).0;
        let go = |back: bool| Action::Navigate {
            back,
            across_files: false,
            edits: false,
        };

        state.apply(Action::GotoLine { tab, line: 10 }, &w);
        state.apply(Action::GotoLine { tab, line: 150 }, &w);
        assert_eq!(state.views[&tab].cursor(), line(&state, 150));

        state.apply(go(true), &w);
        assert_eq!(state.views[&tab].cursor(), line(&state, 10));
        state.apply(go(false), &w);
        assert_eq!(state.views[&tab].cursor(), line(&state, 150));

        // A move within the place we are in is that place moving, not a new
        // one: back still goes to 10, and forward comes back to where the
        // caret actually got to rather than where it first landed.
        state.apply(Action::GotoLine { tab, line: 152 }, &w);
        state.apply(go(true), &w);
        assert_eq!(state.views[&tab].cursor(), line(&state, 10));
        state.apply(go(false), &w);
        assert_eq!(state.views[&tab].cursor(), line(&state, 152));
    }

    /// One trail, whichever file the place is in: back is the place before
    /// this one, and the modified chord is the place before this one in
    /// another file. And an edit above a remembered place moves it with the
    /// text.
    #[test]
    fn the_trail_crosses_tabs_and_follows_edits() {
        let (mut state, w, first) = with_a_file();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/other.rs")),
            Rope::from_str(&"line\n".repeat(50)),
        ));
        state.open_doc_tab(doc);
        let second = state.active_tab_id().unwrap();
        assert_ne!(first, second);

        // Switching tabs is what puts the other view on the trail.
        state.apply(Action::SelectTab(0), &w);
        state.apply(Action::SelectTab(1), &w);
        state.apply(Action::GotoLine { tab: second, line: 40 }, &w);

        // Back is the place before this one, which is in this same file.
        state.apply(
            Action::Navigate { back: true, across_files: false, edits: false },
            &w,
        );
        assert_eq!(state.active_tab_id(), Some(second));
        assert_eq!(state.views[&second].cursor(), 0);
        // And once more reaches the file we were in before that.
        state.apply(
            Action::Navigate { back: true, across_files: false, edits: false },
            &w,
        );
        assert_eq!(state.active_tab_id(), Some(first));
        // Forward across files reads past the places in the file we are in.
        state.apply(
            Action::Navigate { back: false, across_files: true, edits: false },
            &w,
        );
        assert_eq!(state.active_tab_id(), Some(second));

        // Typing above a remembered place moves that place with the text: the
        // trail is mapped through the edit exactly as the carets are.
        state.apply(Action::GotoLine { tab: second, line: 40 }, &w);
        let was = state.views[&second].cursor();
        state.apply(Action::GotoLine { tab: second, line: 0 }, &w);
        state.apply(
            Action::Edit {
                tab: second,
                op: EditOp::Insert("hello".into()),
            },
            &w,
        );
        state.apply(
            Action::Navigate { back: true, across_files: false, edits: false },
            &w,
        );
        assert_eq!(state.views[&second].cursor(), was + 5);
    }

    /// Go to Last Edit walks the same trail past the places you only read: a
    /// file browsed on the way back to the thing you were writing is not
    /// somewhere the chord should stop.
    #[test]
    fn the_last_edit_skips_the_places_that_were_only_read() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str(&"line\n".repeat(300));
        let line = |state: &AppState, n: usize| state.docs[doc].line_range(n).0;

        // Written here...
        state.apply(Action::GotoLine { tab, line: 50 }, &w);
        state.apply(
            Action::Edit {
                tab,
                op: EditOp::Insert("hello".into()),
            },
            &w,
        );
        // ...then read there, and there.
        state.apply(Action::GotoLine { tab, line: 150 }, &w);
        state.apply(Action::GotoLine { tab, line: 250 }, &w);

        state.apply(
            Action::Navigate { back: true, across_files: false, edits: true },
            &w,
        );
        assert_eq!(
            state.docs[doc].line_of(state.views[&tab].cursor()),
            50,
            "the last place the text was changed, not the last place looked at"
        );
        // And plain back from there is still the trail, in order.
        state.apply(
            Action::Navigate { back: false, across_files: false, edits: false },
            &w,
        );
        assert_eq!(state.views[&tab].cursor(), line(&state, 150));
    }

    /// A window putting its tabs back is not somebody going anywhere. Each
    /// restored file lands as the active tab, so without this the trail comes
    /// back holding the restore rather than the work it was keeping.
    #[test]
    fn a_window_coming_back_writes_no_places() {
        let (mut state, w, _tab) = with_a_file();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/other.rs")),
            Rope::from_str(&"line\n".repeat(50)),
        ));
        // As a restore leaves it: the window is waiting to be told which tab
        // was active, which is true for exactly as long as it is coming back.
        state.win_mut().pending_active = Some(0);
        state.open_doc_tab(doc);
        let second = state.active_tab_id().unwrap();
        state.apply(Action::SelectTab(0), &w);
        state.apply(Action::SelectTab(1), &w);
        state.apply(Action::GotoLine { tab: second, line: 40 }, &w);

        state.win_mut().pending_active = None;
        state.apply(
            Action::Navigate { back: true, across_files: false, edits: false },
            &w,
        );
        assert_eq!(
            state.win().status, "no earlier place",
            "nothing the restore did is a place"
        );
    }

    /// Arriving somewhere by a jump that had to *read* the file first is
    /// still arriving: the place you jumped from has to be behind you the
    /// moment you land, not one action later.
    #[test]
    fn a_jump_that_waits_for_a_read_still_leaves_a_way_back() {
        let (mut state, w, first) = with_a_file();
        state.apply(Action::GotoLine { tab: first, line: 0 }, &w);
        let path = PathBuf::from("/tmp/jumped-to.rs");

        // A definition, a diagnostic, a symbol: somewhere in a file nobody
        // here holds yet, so the caret stays put until the read lands.
        state.apply(
            Action::RevealLocation { path: path.clone(), line: 30, col: 0, utf16: false, from: None },
            &w,
        );
        assert!(!state.pending_goto.is_empty(), "still on its way");
        state.apply(
            Action::FileLoaded {
                path: path.clone(),
                text: "line\n".repeat(60).into(),
                disk: None,
            },
            &w,
        );
        assert!(state.pending_goto.is_empty(), "landed");
        let landed = state.active_tab_id().unwrap();
        assert_ne!(landed, first, "in the file we jumped to");

        // And back, right away, with nothing else having happened.
        state.apply(
            Action::Navigate { back: true, across_files: false, edits: false },
            &w,
        );
        assert_eq!(
            state.active_tab_id(),
            Some(first),
            "the place we jumped from"
        );
    }

    /// A file rewritten under us — by a formatter, by git, by another
    /// program — moves the places you were working in it, exactly as it moves
    /// the carets. A place that kept its offset would send you back to a line
    /// that is no longer the one you were on.
    #[test]
    fn a_reload_moves_the_places_in_that_file() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str(&"line\n".repeat(200));
        let path = state.docs[doc].path.clone().unwrap();
        let line = |state: &AppState, n: usize| state.docs[doc].line_range(n).0;

        state.apply(Action::GotoLine { tab, line: 100 }, &w);
        state.apply(Action::GotoLine { tab, line: 10 }, &w);

        // Ten lines arrive above everything, from outside the editor.
        let text = format!("{}{}", "new\n".repeat(10), "line\n".repeat(200));
        state.apply(
            Action::FileReloaded { path, text: text.into(), disk: Some(1), compared: None },
            &w,
        );

        state.apply(
            Action::Navigate { back: true, across_files: false, edits: false },
            &w,
        );
        assert_eq!(
            state.docs[doc].line_of(state.views[&tab].cursor()),
            110,
            "the line we were on, where it is now"
        );
        assert_eq!(state.views[&tab].cursor(), line(&state, 110));
    }

    /// An afternoon's work, walked. The pieces are tested one at a time
    /// above; this is the thing itself — write something, read two places,
    /// go and work in another file, and then find your way back through all
    /// of it — because what the trail is worth is decided by what it holds
    /// after a hundred actions, not by any one of them.
    #[test]
    fn a_session_of_work_walks_back_the_way_it_was_worked() {
        let (mut state, w, a) = with_a_file();
        let doc_a = state.views[&a].doc;
        state.docs[doc_a].text = Rope::from_str(&"line\n".repeat(500));
        let doc_b = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/other.rs")),
            Rope::from_str(&"line\n".repeat(300)),
        ));
        let line_a = |state: &AppState, n: usize| state.docs[doc_a].line_range(n).0;
        let at = |state: &AppState, tab: TabId| {
            let doc = state.views[&tab].doc;
            state.docs[doc].line_of(state.views[&tab].cursor())
        };
        let typing = |tab: TabId| Action::Edit {
            tab,
            op: EditOp::Insert("x".into()),
        };
        let go = |back: bool, edits: bool| Action::Navigate {
            back,
            across_files: false,
            edits,
        };

        // Written at the top of the file...
        state.apply(Action::GotoLine { tab: a, line: 10 }, &w);
        state.apply(typing(a), &w);
        // ...then read two other parts of it, jumping between them.
        state.apply(Action::GotoLine { tab: a, line: 200 }, &w);
        state.apply(Action::GotoLine { tab: a, line: 400 }, &w);
        // ...and moving about within the second changes nothing: it is one
        // place, and it is where the caret got to.
        state.apply(Action::GotoLine { tab: a, line: 410 }, &w);

        // Then off to another file, and worked in. The tab is made the way
        // the editor makes one — the switch to it is an action, because
        // every way a file is opened runs through `apply`, and it is that
        // action which notices the place being left.
        state.open_doc_tab(doc_b);
        let b = state.active_tab_id().unwrap();
        state.apply(Action::SelectTab(0), &w);
        state.apply(Action::SelectTab(1), &w);
        state.apply(typing(b), &w);

        // Back through all of it, one place per press, newest first.
        state.apply(go(true, false), &w);
        assert_eq!(state.active_tab_id(), Some(a), "the file we left");
        assert_eq!(at(&state, a), 410, "where we had got to in it");
        state.apply(go(true, false), &w);
        assert_eq!(at(&state, a), 200);
        state.apply(go(true, false), &w);
        assert_eq!(at(&state, a), 10, "where the writing was");
        state.apply(go(true, false), &w);
        assert_eq!(state.win().status, "no earlier place", "and that is all of it");
        assert_eq!(at(&state, a), 10, "which leaves the caret where it was");

        // And forward again, the same way.
        state.apply(go(false, false), &w);
        assert_eq!(at(&state, a), 200);
        state.apply(go(false, false), &w);
        assert_eq!(at(&state, a), 410);
        state.apply(go(false, false), &w);
        assert_eq!(state.active_tab_id(), Some(b), "back to the work");

        // The last edit is neither of the places that were only read.
        state.apply(go(true, true), &w);
        assert_eq!(state.active_tab_id(), Some(a));
        assert_eq!(at(&state, a), 10);

        // Working somewhere else from here is the other branch: what was
        // ahead was the way back to the file we were in, and we did not take
        // it.
        state.apply(Action::GotoLine { tab: a, line: 400 }, &w);
        state.apply(typing(a), &w);
        state.apply(go(false, false), &w);
        assert_eq!(state.win().status, "no later place");
        assert_eq!(at(&state, a), 400, "still where we are working");
        // But the way back to where the writing was is untouched.
        state.apply(go(true, false), &w);
        assert_eq!(at(&state, a), 10);
        assert_eq!(state.views[&a].cursor(), line_a(&state, 10) + 1, "after what was typed there");
    }

    /// Going back from the palette is going back. A command run by name
    /// arrives wrapped in `RunCommand`, and the walk it does is still the
    /// trail moving its own cursor — not somewhere the user went, which would
    /// be recorded in front of where they had just gone and take the way
    /// forward with it.
    #[test]
    fn going_back_by_name_is_not_somewhere_you_went() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str(&"line\n".repeat(300));
        let line = |state: &AppState, n: usize| state.docs[doc].line_range(n).0;
        let by_name = |back: bool| {
            Action::RunCommand(crate::keymap::Command::Navigate {
                back,
                across_files: false,
                edits: false,
            })
        };

        state.apply(Action::GotoLine { tab, line: 10 }, &w);
        state.apply(Action::GotoLine { tab, line: 200 }, &w);

        state.apply(by_name(true), &w);
        assert_eq!(state.views[&tab].cursor(), line(&state, 10), "back, from the palette");
        state.apply(by_name(false), &w);
        assert_eq!(
            state.views[&tab].cursor(),
            line(&state, 200),
            "and forward still leads back to where we were"
        );
    }

    /// The trail belongs to the window it was walked in. One list for the
    /// program meant going back in the window you were reading in could raise
    /// the *other* window and move a caret nobody was looking at.
    #[test]
    fn the_trail_is_this_windows() {
        let (mut state, w, first) = with_a_file();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/other.rs")),
            Rope::from_str(&"line\n".repeat(50)),
        ));
        state.open_doc_tab(doc);
        let second = state.active_tab_id().unwrap();
        // A trail in the first window: two tabs, and a step between them.
        state.apply(Action::SelectTab(0), &w);
        state.apply(Action::SelectTab(1), &w);
        let one = state.win().id;

        state.apply(Action::NewWindow, &w);
        let two = state.win().id;
        assert_ne!(one, two);
        // Nothing has been walked here, so there is nowhere to go back to —
        // and going back must not reach into the window next door.
        state.apply(
            Action::Navigate { back: true, across_files: false, edits: false },
            &w,
        );
        assert_eq!(state.win().id, two, "still in the window that asked");
        assert_eq!(
            state.win_by(one).unwrap().active_tab_id(),
            Some(second),
            "and the other window is showing what it was showing"
        );

        // Back in the window that has the trail, it still walks.
        state.window = one;
        state.apply(
            Action::Navigate { back: true, across_files: false, edits: false },
            &w,
        );
        assert_eq!(state.active_tab_id(), Some(first));
    }

    /// A file you closed is still somewhere you were working: the place is
    /// kept as the file and the line it was on, so going back asks for that
    /// file — the same way anything is opened — rather than losing the place
    /// with the tab.
    #[test]
    fn back_asks_for_a_file_whose_tab_was_closed() {
        let (mut state, w, _first) = with_a_file();
        let path = PathBuf::from("/tmp/closed-but-worked-in.rs");
        let doc = state.docs.insert(Document::new(
            Some(path.clone()),
            Rope::from_str(&"line\n".repeat(50)),
        ));
        state.open_doc_tab(doc);
        let second = state.active_tab_id().unwrap();
        state.apply(Action::SelectTab(0), &w);
        state.apply(Action::SelectTab(1), &w);
        state.apply(Action::GotoLine { tab: second, line: 40 }, &w);
        state.apply(Action::SelectTab(0), &w);

        // The tab holding it goes, and the rope with it: the place it named
        // becomes the file and the line, which is what can be opened again.
        state.apply(Action::CloseTab(1), &w);
        assert!(state.doc_by_path(&path).is_none(), "nothing holds it now");

        state.apply(
            Action::Navigate { back: true, across_files: false, edits: false },
            &w,
        );
        assert_eq!(
            state.pending_goto,
            [(path, 40, 0, false)],
            "the file we were working in, at the line we were on"
        );
    }

    /// The wheel stops with the last line at the bottom of the window, not at
    /// the top of it — and says so again when the window changes shape.
    #[test]
    fn scrolling_stops_at_the_end_of_the_file() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str(&"x\n".repeat(100));
        // The stop at the end is what this is about, so it is asked for here
        // rather than taken from whichever way the preference ships.
        state.settings_mut().scroll_past_end = false;

        state.apply(Action::ViewportRows { tab, rows: 30, tail: -1.0, cols: 80 }, &w);
        state.apply(Action::Scroll { tab, dx: 0.0, dy: 9_999.0 }, &w);
        assert_eq!(state.views[&tab].scroll_y, 71.0);

        // A taller window shows more, so there is less left to scroll to, and
        // the view is pulled back rather than left past the end.
        state.apply(Action::ViewportRows { tab, rows: 90, tail: -1.0, cols: 80 }, &w);
        assert_eq!(state.views[&tab].scroll_y, 11.0);

        // And with scrolling past the end allowed, the last line comes up to
        // the middle of the window — half a page of blank under it, not a
        // whole one.
        state.settings_mut().scroll_past_end = true;
        state.apply(Action::Scroll { tab, dx: 0.0, dy: 9_999.0 }, &w);
        assert_eq!(state.views[&tab].scroll_y, 56.0);
    }

    /// Wrapped, the end of the file is a line and a row of it: a window
    /// changing shape keeps a view part way into the last line where it is,
    /// and pulls one past it back to that line's last row as a pair.
    #[test]
    fn a_wrapped_view_is_clamped_as_a_line_and_a_row() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str(&format!("a\nb\n{}\n", "x".repeat(200)));
        state.settings_mut().scroll_past_end = false;
        state.views.get_mut(&tab).unwrap().prefs.word_wrap = Some(true);
        // Three rows, wrapped at ten: the long line is twenty rows and the
        // empty last one is the twenty-first, so the end is row eighteen.
        state.apply(Action::ViewportRows { tab, rows: 3, tail: 2.0, cols: 10 }, &w);
        let view = state.views.get_mut(&tab).unwrap();
        (view.scroll_y, view.scroll_row) = (2.5, 4);
        state.apply(Action::ViewportRows { tab, rows: 3, tail: 2.0, cols: 10 }, &w);
        assert_eq!((state.views[&tab].scroll_y, state.views[&tab].scroll_row), (2.5, 4));
        let view = state.views.get_mut(&tab).unwrap();
        (view.scroll_y, view.scroll_row) = (3.0, 0);
        state.apply(Action::ViewportRows { tab, rows: 3, tail: 2.0, cols: 10 }, &w);
        assert_eq!((state.views[&tab].scroll_y, state.views[&tab].scroll_row), (2.0, 18));
    }

    /// A completion is typed at every caret, replaces what was typed towards
    /// it, and is one thing to undo — the name, every run it went in place of,
    /// and the import that came with it.
    #[test]
    fn a_completion_is_typed_at_every_caret() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str("use std;
fn main() { pri
  let x = pri;
}
");
        state.docs[doc].version += 1;
        let was = state.docs[doc].text.to_string();
        // Two carets, each having typed `pri`.
        let first = was.find("pri").unwrap();
        let second = was.rfind("pri").unwrap();
        let caret = |at: usize, primary: bool| Caret {
            anchor: at + 3,
            cursor: at + 3,
            goal_col: None,
            primary,
        };
        state.views.get_mut(&tab).unwrap().set_carets(vec![
            caret(first, true),
            caret(second, false),
        ]);
        let at = first + 3;

        let request = complete(&mut state, tab, at);
        state.apply(
            Action::LspReply {
                request,
                reply: LspReply::Completions {
                    commits: None,
                    items: vec![
                        // With the import it needs, which is what a server
                        // sends as `additionalTextEdits`.
                        crate::workers::lsp::Completion {
                            extra: vec![(
                                crate::workers::lsp::Span {
                                    line: 0,
                                    character: 0,
                                    end_line: 0,
                                    end_character: 0,
                                },
                                "use std::io;\n".to_string(),
                            )],
                            ..completion("println!", "println!(${1:x})")
                        },
                        completion("print!", "print!(${1:x})"),
                    ],
                    incomplete: false,
                },
            },
            &w,
        );
        let session = state.completions().expect("a list");
        assert_eq!(session.shown.len(), 2, "both match `pri`");
        // The shorter of two names that begin the same way is the closer fit.
        assert_eq!(session.item().map(|i| i.label.as_str()), Some("print!"));
        assert_eq!(session.start(), at - 3, "back to the start of what was typed");

        // The one that is not first, taken from the keyboard.
        state.apply(Action::MoveCompletion { by: 1 }, &w);
        assert_eq!(
            state.completions().and_then(|s| s.item()).map(|i| i.label.as_str()),
            Some("println!")
        );
        state.apply(Action::AcceptCompletion { index: None }, &w);
        let now = state.docs[doc].text.to_string();
        assert!(now.starts_with("use std::io;\nuse std;"), "the import came with it: {now}");
        assert!(now.contains("fn main() { println!(x)"), "{now}");
        assert!(now.contains("let x = println!(x);"), "at the other caret too: {now}");
        assert!(state.completions().is_none(), "and the list is done with");
        // The placeholder is left selected at every caret, so the next thing
        // typed replaces it rather than joining it.
        let carets = state.views[&tab].carets().to_vec();
        assert_eq!(carets.len(), 2);
        for caret in &carets {
            let (start, end) = caret.range();
            assert_eq!(state.docs[doc].text.slice(start..end).to_string(), "x");
        }

        // One press takes the whole of it back.
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), was);
    }

    /// Typing narrows the list where it stands. No question is asked — that is
    /// what makes typing through a list free — and a word the list has nothing
    /// for takes it down rather than leaving an empty box on the screen.
    #[test]
    fn typing_narrows_the_list_without_asking_again() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str("fn main() { pr
");
        state.docs[doc].version += 1;
        let at = state.docs[doc].text.to_string().find("pr").unwrap() + 2;
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret {
            anchor: at,
            cursor: at,
            goal_col: None,
            primary: true,
        }]);

        let request = complete(&mut state, tab, at);
        state.apply(
            Action::LspReply {
                request,
                reply: LspReply::Completions {
                    commits: None,
                    items: vec![
                        completion("println!", "println!"),
                        completion("proc_macro", "proc_macro"),
                    ],
                    incomplete: false,
                },
            },
            &w,
        );
        assert_eq!(state.completions().map(|s| s.shown.len()), Some(2));
        let asked = state.asks.len();

        state.apply(Action::Edit { tab, op: EditOp::Insert("i".into()) }, &w);
        assert_eq!(state.completions().map(|s| s.shown.len()), Some(1), "`pri` is one of them");
        assert_eq!(state.asks.len(), asked, "and nothing was asked to find that out");

        // A letter none of them has: the list is not an empty box, it is gone.
        state.apply(Action::Edit { tab, op: EditOp::Insert("z".into()) }, &w);
        assert!(state.completions().is_none());
    }

    /// The list is about the word the caret is in. Move the caret and it is
    /// about nothing — checked at the read, so there is no frame in which the
    /// caret has moved and the list has not.
    #[test]
    fn a_list_is_dropped_the_moment_the_caret_leaves() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let at = state.docs[doc].text.to_string().find("main").unwrap() + 4;
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret {
            anchor: at,
            cursor: at,
            goal_col: None,
            primary: true,
        }]);
        let request = complete(&mut state, tab, at);
        state.apply(
            Action::LspReply {
                request,
                reply: LspReply::Completions {
                    commits: None,
                    items: vec![completion("main", "main")],
                    incomplete: false,
                },
            },
            &w,
        );
        assert!(state.completions().is_some());

        // The caret moves without the text changing, which no edit reports.
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret {
            anchor: 0,
            cursor: 0,
            goal_col: None,
            primary: true,
        }]);
        assert!(state.completions().is_none(), "about a word nobody is in");
        // And the keys it claims go back to being the editor's on that frame.
        let next = crate::keymap::Command::CompletionMove { by: 1 };
        assert!(next.to_action(&state).is_none());
    }

    /// One row, as a server sends it.
    fn completion(label: &str, insert: &str) -> crate::workers::lsp::Completion {
        crate::workers::lsp::Completion {
            label: label.to_string(),
            detail: String::new(),
            kind: 3,
            snippet: insert.contains("${"),
            insert: insert.to_string(),
            filter: label.to_string(),
            sort: label.to_string(),
            deprecated: false,
            suffix: String::new(),
            resolvable: false,
            documented: false,
            commits: None,
            goes_on: false,
            index: 0,
            over: None,
            extra: Vec::new(),
            preselect: false,
        }
    }

    /// A block of code in a Markdown file is asked about at its own server, at
    /// the same place, and what is said of it is about the file it is in.
    #[test]
    fn a_block_of_code_in_markdown_is_asked_about_as_its_language() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].language = Language::Markdown;
        state.docs[doc].text = Rope::from_str("prose\n\n```js\nconst n = 1;\nn;\n```\n\n```js\nm\n```\n");
        let own = state.docs[doc].path.clone().unwrap();
        known_project(&mut state, own.clone(), Language::Markdown, None);
        let at = |state: &AppState, line| state.docs[doc].text.line_to_char(line);
        let query = |state: &mut AppState, kind, line| {
            let at = Some(at(state, line));
            state.apply(Action::LspQuery { view: tab, kind, at, auto: false }, &w);
        };
        query(&mut state, Ask::Hover, 4);
        assert!(state.docs[doc].embedded.is_none(), "its project comes first");
        state.apply(Action::ProjectFound { path: own.clone(), language: Language::JavaScript, root: Some("/js".into()) }, &w);
        let sent = |state: &AppState, kind| state.asks.iter().find(|(_, ask)| ask.kind == kind).map(|(id, ask)| (*id, ask.asked.clone().unwrap())).unwrap();
        let mut named = own.clone().into_os_string();
        named.push(".js");
        let named = PathBuf::from(named);
        let (_, asked) = sent(&state, Ask::Hover);
        assert_eq!((&asked.path, asked.language, asked.line, asked.character), (&named, Language::JavaScript, 4, 0));
        assert_eq!(asked.root, Some("/js".into()));
        assert_eq!(state.docs[doc].embedded.as_ref().unwrap().lines, 3..5);

        // What is said of it is in its language, as is the popup.
        let (request, _) = sent(&state, Ask::Hover);
        state.apply(Action::LspReply { request, reply: LspReply::Hover("```\nconst n: 1\n```".into()) }, &w);
        let popup = state.win().popups[0].id;
        assert_eq!(state.docs[state.views[&popup].doc].language, Language::JavaScript);
        state.close_popup_of(tab, &w);

        // Where it is declared is in this file, and no other is opened.
        query(&mut state, Ask::Definition, 4);
        let (request, _) = sent(&state, Ask::Definition);
        let place = crate::workers::lsp::Loc { path: named.clone(), line: 3, character: 6 };
        state.apply(Action::LspReply { request, reply: LspReply::Locations(vec![place]) }, &w);
        assert_eq!(state.docs.values().filter(|doc| doc.path.is_some()).count(), 1);
        assert_eq!(state.views[&tab].cursor(), at(&state, 3) + 6);

        // An import goes at the top of the block, not of the file.
        let after = at(&state, 4) + 1;
        state.views.get_mut(&tab).unwrap().set_cursor(after, false);
        state.apply(Action::LspQuery { view: tab, kind: Ask::Complete, at: None, auto: false }, &w);
        let (request, _) = sent(&state, Ask::Complete);
        let row = crate::workers::lsp::Completion { extra: vec![(replaced(0, 0), "import name\n".into())], ..completion("name", "name") };
        state.apply(Action::LspReply { request, reply: LspReply::Completions { items: vec![row], incomplete: false, commits: None } }, &w);
        state.apply(Action::AcceptCompletion { index: None }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "prose\n\n```js\nimport name\nconst n = 1;\nname;\n```\n\n```js\nm\n```\n");

        // A name in it is renamed in a file with work in it.
        let was = state.docs[doc].text.to_string();
        assert!(state.docs[doc].edited());
        state.apply(Action::LspRenameTo { view: tab, at: after, name: "other".into() }, &w);
        let (request, _) = sent(&state, Ask::Rename);
        let fix = Fix::Edit { path: named.clone(), version: None, edits: vec![(crate::workers::lsp::Span { line: 5, end_line: 5, ..replaced(0, 4) }, "other".into())] };
        state.apply(Action::LspReply { request, reply: LspReply::Edits(vec![fix]) }, &w);
        assert_eq!(state.docs[doc].text.to_string(), was.replace("name;", "other;"), "{}", state.win().status);

        // And so is what can be done about it, which is written there too: over
        // the blank lines the server has for what is above.
        state.views.get_mut(&tab).unwrap().set_cursor(after, false);
        state.apply(Action::LspQuery { view: tab, kind: Ask::Actions, at: None, auto: false }, &w);
        let (answer, asked) = sent(&state, Ask::Actions);
        assert_eq!(asked.path, named);
        let offer = crate::workers::lsp::CodeAction { title: "Extract".into(), kind: "refactor".into(), preferred: false, disabled: None };
        state.apply(Action::LspReply { request: answer, reply: LspReply::Actions(vec![offer]) }, &w);
        state.apply(Action::ClosePalette, &w);
        state.apply(Action::LspInvoke { view: tab, answer, index: 0 }, &w);
        let request = *state.asks.iter().find(|(_, ask)| ask.kind == Ask::Actions).expect("run").0;
        let by = crate::workers::lsp::ServerQuestion::about("typescript-language-server");
        let made = Fix::Edit { path: named.clone(), version: None, edits: vec![(replaced(0, 0), "const top = 1;".into())] };
        state.apply(Action::LspApplyEdit { asked: by, fixes: vec![made] }, &w);
        assert!(state.docs[doc].text.to_string().contains("```js\nconst top = 1;\nimport name\n"), "{}", state.docs[doc].text);
        // The change is what was asked for, not one that came between.
        let said = state.win().status.clone();
        state.apply(Action::LspReply { request, reply: LspReply::Done }, &w);
        assert_eq!(state.win().status, said);
        state.apply(Action::Undo { tab }, &w);

        // Complaints about an example are not listed as the project's.
        let by = crate::workers::lsp::key_of(Language::JavaScript, &Some("/js".into())).unwrap();
        state.diagnostics(&by, named.clone(), None, document::Channel::Pushed, vec![complaint(4, Severity::Error, "bad")]);
        assert!(state.elsewhere.is_empty());

        // Another block is told in the place of this one, and prose is prose.
        query(&mut state, Ask::Hover, 9);
        assert_eq!(state.docs[doc].embedded.as_ref().unwrap().lines, 9..10);
        query(&mut state, Ask::Hover, 0);
        assert_eq!(sent(&state, Ask::Hover).1.path, own);
        state.apply(Action::LspServerLost { language: Language::JavaScript, root: Some("/js".into()), reopen: false }, &w);
        assert!(state.docs[doc].embedded.is_none());
    }

    /// A script of a page is told of with the others of the page, and a name
    /// they share is renamed in all of them.
    #[test]
    fn a_script_of_a_page_is_asked_about_as_one() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].language = Language::Html;
        state.docs[doc].text = Rope::from_str("<script>\nlet n = 1;\n</script>\n<p>\n<script>\nn;\n</script>\n");
        let own = state.docs[doc].path.clone().unwrap();
        for language in [Language::Html, Language::JavaScript] {
            known_project(&mut state, own.clone(), language, None);
        }
        state.views.get_mut(&tab).unwrap().set_cursor(state.docs[doc].text.line_to_char(5), false);
        let request = ask(&mut state, tab, Ask::Rename);
        state.asks.remove(&request);
        let rename = |state: &mut AppState| {
            state.lsp_query(tab, Question { detail: Detail::Name("m".into()), ..Question::about(Ask::Rename) }, &w);
            state.asks.iter().find(|(_, ask)| ask.kind == Ask::Rename).map(|(id, ask)| (*id, ask.asked.clone().unwrap().path)).unwrap()
        };
        let (request, path) = rename(&mut state);
        assert_eq!(path.extension().unwrap(), "js");
        let on = |line| (crate::workers::lsp::Span { line, ..replaced(if line == 1 { 4 } else { 0 }, if line == 1 { 5 } else { 1 }) }, "m".to_string());
        let on = |line| { let (span, text) = on(line); (crate::workers::lsp::Span { end_line: line, ..span }, text) };
        let fix = Fix::Edit { path, version: None, edits: vec![on(1), on(5)] };
        state.apply(Action::LspReply { request, reply: LspReply::Edits(vec![fix]) }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "<script>\nlet m = 1;\n</script>\n<p>\n<script>\nm;\n</script>\n");

        // With no server for it, the page's own answers.
        state.lsp.insert((Language::JavaScript, None), LspStatus::NotInstalled { tried: "typescript-language-server".into(), offer: Some("typescript-language-server".into()) });
        assert_eq!(rename(&mut state).1, own);
    }

    /// What was extracted is named next, where it is in the file being typed in.
    #[test]
    fn what_a_server_wrote_is_renamed_when_it_asks() {
        let (mut state, w, tab, doc) = able_file(Default::default());
        let path = state.docs[doc].path.clone().unwrap();
        state.apply(Action::LspRenameAt { path: "/elsewhere.rs".into(), line: 0, character: 3 }, &w);
        assert_eq!(asked(&state, Ask::Naming), None);
        state.apply(Action::LspRenameAt { path, line: 0, character: 3 }, &w);
        assert!(asked(&state, Ask::Naming).is_some());
        assert_eq!(state.views[&tab].cursor(), 3);
    }

    /// Where an offer says to go on typing is found in the text as it is after
    /// all of its edits, in a file whose lines end in two characters too.
    #[test]
    fn an_offer_leaves_the_caret_where_it_says() {
        for ending in ["\n", "\r\n"] {
            let (mut state, w, tab, doc) = able_file(Default::default());
            state.docs[doc].text = Rope::from_str(&format!("a{ending}b(1 + 2);{ending}"));
            state.docs[doc].line_ending = document::LineEnding::detect(&state.docs[doc].text).unwrap_or_default();
            let path = state.docs[doc].path.clone().unwrap();
            let place = |line, from, to| crate::workers::lsp::Span { line, character: from, end_line: line, end_character: to };
            let text = "let x =\n1 + 2;\n".to_string();
            let edits = vec![(place(1, 2, 7), "x".to_string()), (place(0, 0, 0), "// b\n".to_string()), (place(1, 0, 0), text.clone())];
            let stop = crate::workers::lsp::Stop { path: path.clone(), span: place(1, 0, 0), text, run: (8, 13), named: true };
            let request = ask(&mut state, tab, Ask::Actions);
            let fixes = vec![Fix::Edit { path, version: None, edits }];
            state.apply(Action::LspReply { request, reply: LspReply::EditsTo(fixes, stop) }, &w);
            assert_eq!(state.docs[doc].text.to_string(), "// b\na\nlet x =\n1 + 2;\nb(x);\n".replace('\n', ending));
            let (start, end) = state.views[&tab].primary().range();
            assert_eq!(state.docs[doc].text.slice(start..end).to_string(), "1 + 2");
            assert!(asked(&state, Ask::Naming).is_some());
        }
    }

    /// What a row on the first line says it replaces.
    fn replaced(character: usize, end_character: usize) -> crate::workers::lsp::Span {
        crate::workers::lsp::Span { line: 0, character, end_line: 0, end_character }
    }

    /// A server that writes a string whole takes the quote after the caret with
    /// it, at every caret, and nothing typed over or not there.
    #[test]
    fn a_completion_replaces_past_the_caret_what_it_writes_again() {
        let run = |text: &str, carets: &[usize], typed: Option<&str>| {
            let (mut state, w, tab, doc) = able_file(Default::default());
            state.apply(Action::SelectAll { tab }, &w);
            state.apply(Action::Edit { tab, op: EditOp::Insert(text.into()) }, &w);
            let all = carets.iter().enumerate().map(|(at, cursor)| Caret { anchor: *cursor, cursor: *cursor, goal_col: None, primary: at == 0 }).collect();
            state.views.get_mut(&tab).unwrap().set_carets(all);
            let request = complete(&mut state, tab, 3);
            let row = crate::workers::lsp::Completion { over: Some(replaced(0, 4)), filter: "\"name\"".into(), ..completion("name", "\"name\"") };
            state.apply(Action::LspReply { request, reply: LspReply::Completions { items: vec![row], incomplete: false, commits: None } }, &w);
            if let Some(typed) = typed {
                state.apply(Action::Edit { tab, op: EditOp::Insert(typed.into()) }, &w);
            }
            state.apply(Action::AcceptCompletion { index: None }, &w);
            state.docs[doc].text.to_string()
        };
        assert_eq!(run("\"na\"
\"na\"
", &[3], None), "\"name\"
\"na\"
");
        assert_eq!(run("\"na\"
\"na\"
", &[3], Some("m")), "\"name\"
\"na\"
", "typed on since");
        assert_eq!(run("\"na\"
na\"
", &[3, 7], None), "\"name\"
\"name\"
");
        assert_eq!(run("\"na\"
na
", &[3, 7], None), "\"name\"
\"name\"
", "there is no quote there");
    }

    /// A name that needs brackets takes the dot before it, which TypeScript says
    /// of that row alone: the others are still found by what is typed of them.
    #[test]
    fn a_row_replaces_what_it_says_and_no_other_row_does() {
        for (row, text) in [(0, "o.cat;\n"), (1, "o[\"c-b\"];\n")] {
            let (mut state, w, tab, doc) = able_file(Default::default());
            state.apply(Action::SelectAll { tab }, &w);
            state.apply(Action::Edit { tab, op: EditOp::Insert("o.c;\n".into()) }, &w);
            state.views.get_mut(&tab).unwrap().set_cursor(3, false);
            let request = complete(&mut state, tab, 3);
            let brackets = crate::workers::lsp::Completion { over: Some(replaced(1, 2)), filter: ".c-b".into(), ..completion("c-b", "[\"c-b\"]") };
            let items = vec![brackets, completion("cat", "cat")];
            state.apply(Action::LspReply { request, reply: LspReply::Completions { items, incomplete: false, commits: None } }, &w);
            let list = state.completions().unwrap();
            assert_eq!((list.shown.len(), list.start()), (2, 2));
            let at = list.shown.iter().position(|at| *at == 1 - row).unwrap();
            state.apply(Action::AcceptCompletion { index: Some(at) }, &w);
            assert_eq!(state.docs[doc].text.to_string(), text);
        }
    }

    /// A question about what could be typed at `at`, as `lsp_query` files one.
    fn complete(state: &mut AppState, view: TabId, at: usize) -> u64 {
        let doc = state.views[&view].doc;
        let version = state.docs[doc].version;
        state.file(PendingAsk { auto: true, ..PendingAsk::new(Ask::Complete, view, at, doc, version) })
    }

    /// However low the window, the list leaves the line being typed in sight, and
    /// stays on its side of it as typing leaves fewer names.
    #[test]
    fn a_list_never_covers_the_line_it_is_typed_in() {
        for height in [120.0, 150.0, 200.0, 260.0, 400.0, 800.0] {
            for line in [0, 3, 8, 14] {
                let ctx = egui::Context::default();
                let (mut state, w, tab) = with_a_file();
                let doc = state.views[&tab].doc;
                state.docs[doc].text = Rope::from_str(&"pr\n".repeat(16));
                state.docs[doc].version += 1;
                let draw = |state: &mut AppState| {
                    let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, height)));
                    let mut actions = Vec::new();
                    let raw = egui::RawInput { screen_rect, ..Default::default() };
                    let out = crate::testing::frame(&ctx, raw, |ui| actions = crate::ui::render(state, ui));
                    for action in actions {
                        state.apply(action, &w);
                    }
                    out.platform_output.ime.map(|ime| ime.cursor_rect)
                };
                draw(&mut state);
                draw(&mut state);
                let at = line * 3 + 2;
                state.views.get_mut(&tab).unwrap().set_cursor(at, false);
                draw(&mut state);
                let request = complete(&mut state, tab, at);
                let names = (0..30).map(|n| if n < 2 { format!("print{n}") } else { format!("pro{n}") });
                let items = names.map(|name| completion(&name, &name)).collect();
                state.apply(Action::LspReply { request, reply: LspReply::Completions { items, incomplete: false, commits: None } }, &w);
                let id = egui::Id::unique(("completion", state.win().id.0));
                let mut sides = Vec::new();
                for typed in ["", "i"] {
                    if !typed.is_empty() {
                        state.apply(Action::Edit { tab, op: EditOp::Insert(typed.into()) }, &w);
                    }
                    let caret = (0..3).filter_map(|_| draw(&mut state)).last().expect("the caret is on screen");
                    let (top, bottom) = (caret.top(), caret.bottom());
                    let list = ctx.memory(|m| m.area_rect(id)).expect("a list is up");
                    assert!(list.bottom() <= top + 1.0 || list.top() >= bottom - 1.0, "{height} {line} {typed:?}: {list:?} over {top}..{bottom}");
                    sides.push(list.top() >= bottom - 1.0);
                }
                assert!(sides.windows(2).all(|pair| pair[0] == pair[1]), "{height} {line}: it changed sides");
            }
        }
    }

    /// A number is not the beginning of a name.
    #[test]
    fn a_number_opens_no_list() {
        let (mut state, w, tab, doc) = able_file(Default::default());
        for (before, typed, is_asked) in [("width: 1", "0", false), ("a1", "0", true), ("pri", "n", true)] {
            state.docs[doc].text = Rope::from_str(before);
            state.docs[doc].version += 1;
            state.views.get_mut(&tab).unwrap().set_cursor(before.chars().count(), false);
            state.asks.clear();
            state.apply(Action::Edit { tab, op: EditOp::Insert(typed.into()) }, &w);
            assert_eq!(asked(&state, Ask::Complete).is_some(), is_asked, "{before}{typed}");
        }
    }

    /// What is waited for is said until it is there, and no longer.
    #[test]
    fn the_status_line_waits_no_longer_than_the_answer() {
        let (mut state, w, tab, doc) = able_file(Default::default());
        let path = state.docs[doc].path.clone().unwrap();
        let places = [0, 1].map(|character| crate::workers::lsp::Loc { path: path.clone(), line: 0, character });
        let refer = || Action::LspQuery { view: tab, kind: Ask::References, at: None, auto: false };
        state.apply(refer(), &w);
        assert!(state.win().status.contains(Ask::References.label()), "{}", state.win().status);
        let request = *state.asks.iter().find(|(_, ask)| ask.kind == Ask::References).expect("asked").0;
        state.apply(Action::LspReply { request, reply: LspReply::Locations(places.to_vec()) }, &w);
        assert!(state.win().palette.is_some());
        assert_eq!(state.win().status, "");
        // Something else said meanwhile is not its to take down.
        state.apply(refer(), &w);
        state.set_status("saved");
        state.call_off(|_, ask| ask.kind == Ask::References, &w);
        assert_eq!(state.win().status, "saved");
    }

    /// Places outside the file, or that end before they start, are taken as the
    /// nearest there is: a server that has lost its place takes nothing with it.
    #[test]
    fn places_outside_the_file_do_no_harm() {
        use crate::workers::lsp::{Hint, Loc, Overloads, Signature, Span, Symbol, Token};
        let (mut state, w, tab, doc) = able_file(Default::default());
        let path = state.docs[doc].path.clone().unwrap();
        for far in [i32::MAX as usize, 3] {
            for (line, character, end_line, end_character) in [(far, far, far, far), (0, far, 0, far), (0, 0, far, 0), (0, 2, 0, 0), (1, 0, 0, far)] {
                let span = Span { line, character, end_line, end_character };
                let fix = || Fix::Edit { path: path.clone(), version: None, edits: vec![(span, "y\n".into())] };
                let row = crate::workers::lsp::Completion { over: Some(span), extra: vec![(span, "z".into())], ..completion("x", "x${1:y}") };
                let symbol = Symbol { name: "x".into(), detail: String::new(), kind: 5, line, character, end_line, end_character, whole: span, depth: 0 };
                let replies = [
                    (Ask::Hints, LspReply::Hints(vec![Hint { line, character, label: "x".into() }])),
                    (Ask::Tokens, LspReply::Tokens(vec![Token { line, character, length: u32::MAX as usize, scope: "type" }])),
                    (Ask::Blocks, LspReply::Blocks(vec![(line.min(end_line), far)])),
                    (Ask::Colors, LspReply::Colors(vec![(span, [0; 4])])),
                    (Ask::Occurrences, LspReply::Ranges(vec![span])),
                    (Ask::Widen, LspReply::Holding(vec![span])),
                    (Ask::Naming, LspReply::Naming { span, placeholder: "x".into() }),
                    (Ask::Symbols, LspReply::Symbols(vec![symbol])),
                    (Ask::Signature, LspReply::Signature(Overloads { all: vec![Signature { label: "f(x)".into(), active: Some((0, 1)), doc: String::new() }], shown: 0 })),
                    (Ask::Definition, LspReply::Locations(vec![Loc { path: path.clone(), line, character }])),
                    (Ask::Rename, LspReply::Edits(vec![fix()])),
                    (Ask::Actions, LspReply::EditsTo(vec![fix()], crate::workers::lsp::Stop { path: path.clone(), span, text: "y\n".into(), run: (0, far), named: false })),
                    (Ask::Complete, LspReply::Completions { items: vec![row], incomplete: false, commits: None }),
                ];
                for (kind, reply) in replies {
                    let request = ask(&mut state, tab, kind);
                    state.apply(Action::LspReply { request, reply }, &w);
                    if kind == Ask::Complete {
                        state.apply(Action::AcceptCompletion { index: None }, &w);
                    }
                    state.apply(Action::Edit { tab, op: EditOp::Newline }, &w);
                    typed_into(&mut state, &w, tab);
                    let length = state.docs[doc].len_chars();
                    assert!(state.views[&tab].carets().iter().all(|caret| caret.cursor <= length && caret.anchor <= length), "{kind:?}");
                }
                let mut item = complaint(line, Severity::Error, "x");
                (item.start_u16, item.end_line, item.end_u16) = (character, end_line, end_character);
                let by = server(&state, doc);
                state.apply(Action::Diagnostics { by, path: path.clone(), version: None, said: Default::default(), items: vec![item] }, &w);
                typed_into(&mut state, &w, tab);
            }
        }
    }

    /// A property is accepted and its values are asked for, where the caret is
    /// then.
    #[test]
    fn a_row_with_more_to_come_asks_for_it() {
        for goes_on in [true, false] {
            let (mut state, w, tab, doc) = able_file(Default::default());
            state.docs[doc].text = Rope::from_str("a{dis}");
            state.views.get_mut(&tab).unwrap().set_cursor(5, false);
            let request = complete(&mut state, tab, 5);
            let row = crate::workers::lsp::Completion { goes_on, snippet: true, ..completion("display", "display: $0;") };
            state.apply(Action::LspReply { request, reply: LspReply::Completions { items: vec![row], incomplete: false, commits: None } }, &w);
            state.apply(Action::AcceptCompletion { index: None }, &w);
            assert_eq!(state.docs[doc].text.to_string(), "a{display: ;}");
            assert_eq!(state.views[&tab].cursor(), 11);
            assert_eq!(asked(&state, Ask::Complete).is_some(), goes_on);
        }
    }

    /// The import a server works out for the row accepted lands in the text
    /// that is there by then, and is taken back with the name.
    #[test]
    fn an_import_that_comes_after_the_name_is_part_of_the_same_step() {
        let accept = |typed: &str| {
            let (mut state, w, tab) = with_a_file();
            let doc = state.views[&tab].doc;
            state.docs[doc].text = Rope::from_str("use std;\n\nHas\n");
            state.docs[doc].version += 1;
            state.docs[doc].lsp_open = true;
            state.docs[doc].lsp_synced = state.docs[doc].version;
            state.views.get_mut(&tab).unwrap().set_carets(vec![Caret { anchor: 13, cursor: 13, goal_col: None, primary: true }]);
            let request = complete(&mut state, tab, 13);
            let row = crate::workers::lsp::Completion { resolvable: true, ..completion("HashMap", "HashMap") };
            state.apply(
                Action::LspReply { request, reply: LspReply::Completions { items: vec![row], incomplete: false, commits: None } },
                &w,
            );
            state.apply(Action::AcceptCompletion { index: None }, &w);
            assert_eq!(state.docs[doc].text.to_string(), "use std;\n\nHashMap\n", "nothing waits for it");
            let request = state.asks.iter().find(|(_, ask)| ask.kind == Ask::Resolve).map(|(id, _)| *id).expect("asked");
            if !typed.is_empty() {
                state.apply(Action::Edit { tab, op: EditOp::Insert(typed.into()) }, &w);
            }
            (state, w, tab, doc, request)
        };
        let import = |line| {
            let span = crate::workers::lsp::Span { line, character: 0, end_line: line, end_character: 0 };
            LspReply::Resolved(vec![(span, "use map;\n".to_string())])
        };

        let (mut state, w, tab, doc, request) = accept("");
        state.apply(Action::LspReply { request, reply: import(1) }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "use std;\nuse map;\n\nHashMap\n");
        assert_eq!(state.views[&tab].cursor(), 26, "the caret stays after the name");
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "use std;\n\nHas\n", "one press takes back both");
        state.apply(Action::Redo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "use std;\nuse map;\n\nHashMap\n");
        assert_eq!(state.views[&tab].cursor(), 26);

        // Typed on since: it still belongs above, as a step of its own.
        let (mut state, w, tab, doc, request) = accept("x");
        state.apply(Action::LspReply { request, reply: import(1) }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "use std;\nuse map;\n\nHashMapx\n");
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "use std;\n\nHashMapx\n");

        // Below what has changed, its place is a guess.
        let (mut state, w, _, doc, request) = accept("");
        state.apply(Action::LspReply { request, reply: import(3) }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "use std;\n\nHashMap\n");
        assert!(state.win().status.contains("nothing was imported"), "{}", state.win().status);
    }

    /// Letters typed while the list is on its way are not a new question.
    #[test]
    fn a_question_is_carried_over_the_letters_typed_after_it() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str("pr\n");
        state.docs[doc].version += 1;
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret { anchor: 2, cursor: 2, goal_col: None, primary: true }]);
        let request = complete(&mut state, tab, 2);
        let path = state.docs[doc].path.clone().expect("a file");
        let asked = popup::Asked { path, line: 0, character: 2, language: Language::Rust, root: None };
        state.asks.get_mut(&request).unwrap().asked = Some(asked);
        state.apply(Action::Edit { tab, op: EditOp::Insert("i".into()) }, &w);
        let waiting: Vec<u64> = state.asks.iter().filter(|(_, ask)| ask.kind == Ask::Complete).map(|(id, _)| *id).collect();
        assert_eq!(waiting, [request], "still the one question");
        let items = vec![completion("print", "print"), completion("prune", "prune")];
        state.apply(Action::LspReply { request, reply: LspReply::Completions { items, incomplete: false, commits: None } }, &w);
        let shown = state.completions().expect("a list for what is there now");
        assert_eq!((shown.shown.len(), shown.at, shown.start()), (1, 3, 0));
    }

    /// A partial list stays up, narrowed, while the server is asked for the
    /// longer name, and what was picked in it meanwhile stays picked.
    #[test]
    fn a_partial_list_is_kept_while_the_next_one_comes() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str("p\n");
        state.docs[doc].version += 1;
        state.views.get_mut(&tab).unwrap().set_cursor(1, false);
        let request = complete(&mut state, tab, 1);
        let rows = |names: &[&str]| names.iter().map(|name| completion(name, name)).collect::<Vec<_>>();
        let reply = |request, names: &[&str]| Action::LspReply {
            request,
            reply: LspReply::Completions { items: rows(names), incomplete: true, commits: None },
        };
        state.apply(reply(request, &["print", "prune", "pop"]), &w);
        state.apply(Action::Edit { tab, op: EditOp::Insert("r".into()) }, &w);
        assert_eq!(state.completions().expect("still up").shown.len(), 2);
        state.apply(Action::MoveCompletion { by: 1 }, &w);
        let picked = |state: &AppState| state.completions().and_then(|list| list.item()).map(|item| item.label.clone());
        let before = picked(&state).expect("a pick");
        let request = complete(&mut state, tab, 2);
        state.apply(reply(request, &["proc", "prune", "print"]), &w);
        assert_eq!(picked(&state), Some(before));
        assert_eq!(state.completions().map(|list| list.shown.len()), Some(3));
    }

    /// Taken back to less than a list was asked for, the server is asked again:
    /// it may have sent only the names that went on from there.
    #[test]
    fn a_list_is_asked_for_again_behind_where_it_was() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str("pri\n");
        state.docs[doc].version += 1;
        state.views.get_mut(&tab).unwrap().set_cursor(3, false);
        let request = complete(&mut state, tab, 3);
        let items = vec![completion("print", "print")];
        state.apply(Action::LspReply { request, reply: LspReply::Completions { items, incomplete: false, commits: None } }, &w);
        let asking = |state: &AppState| state.asks.values().any(|ask| ask.kind == Ask::Complete);
        state.apply(Action::Edit { tab, op: EditOp::Insert("n".into()) }, &w);
        state.apply(Action::Edit { tab, op: EditOp::Backspace }, &w);
        assert!(!asking(&state), "back where it was asked, the list is whole");
        state.apply(Action::Edit { tab, op: EditOp::Backspace }, &w);
        assert!(asking(&state));
        assert!(state.completions().is_some(), "what there is stays until then");
        state.apply(Action::Edit { tab, op: EditOp::Backspace }, &w);
        state.apply(Action::Edit { tab, op: EditOp::Backspace }, &w);
        assert!(state.win().completion.is_none(), "nothing is left of the word");
    }

    /// A name with a separator in it is typed through to its end, and what is
    /// typed at the carets above does not lose the list its place.
    #[test]
    fn a_list_is_narrowed_past_a_separator_and_at_every_caret() {
        let open = |text: &str, carets: &[usize], names: &[&str]| {
            let (mut state, w, tab) = with_a_file();
            let doc = state.views[&tab].doc;
            state.docs[doc].text = Rope::from_str(text);
            state.docs[doc].version += 1;
            let at = carets[carets.len() - 1];
            let caret = |cursor: &usize| Caret { anchor: *cursor, cursor: *cursor, goal_col: None, primary: *cursor == at };
            state.views.get_mut(&tab).unwrap().set_carets(carets.iter().map(caret).collect());
            let request = complete(&mut state, tab, at);
            let items = names.iter().map(|name| completion(name, name)).collect();
            state.apply(Action::LspReply { request, reply: LspReply::Completions { items, incomplete: false, commits: None } }, &w);
            (state, w, tab)
        };
        let shown = |state: &AppState| state.completions().map(|list| list.shown.len());
        let (mut state, w, tab) = open("println\n", &[7], &["println!", "println"]);
        let mut typed = |text: &str| {
            state.apply(Action::Edit { tab, op: EditOp::Insert(text.into()) }, &w);
            shown(&state)
        };
        assert_eq!(typed("!"), Some(1));
        assert_eq!(typed("("), None, "no name goes on like that");

        let (mut state, w, tab) = open("p\np\n", &[1, 3], &["print", "prune", "pop"]);
        state.apply(Action::Edit { tab, op: EditOp::Insert("r".into()) }, &w);
        let list = state.completions().expect("still up");
        assert_eq!((list.shown.len(), list.start(), list.at), (2, 3, 5));
    }

    /// Edits worked out against a text that has changed are not made, in any
    /// of the files they touch.
    #[test]
    fn a_rename_of_text_that_moved_on_is_refused_whole() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].lsp_open = true;
        let (was, version) = (state.docs[doc].text.to_string(), state.docs[doc].version);
        let path = state.docs[doc].path.clone().expect("a file");
        let elsewhere = path.with_file_name("not-open.rs");
        std::fs::write(&elsewhere, "main\n").unwrap();
        let span = crate::workers::lsp::Span { line: 0, character: 0, end_line: 0, end_character: 2 };
        let fix = |path: &PathBuf, version| Fix::Edit { path: path.clone(), version, edits: vec![(span, "pub fn".into())] };
        let moved_on = Footing::Texts(vec![(doc, version + 1)]);
        assert!(!state.apply_fixes(vec![fix(&elsewhere, None), fix(&path, None)], &moved_on, &w));
        assert!(!state.apply_fixes(vec![fix(&path, Some(version + 1))], &Footing::Alone, &w));
        assert_eq!(state.docs[doc].text.to_string(), was);
        assert!(state.win().status.contains("changed while"), "{}", state.win().status);
        assert!(state.apply_fixes(vec![fix(&path, Some(version))], &moved_on, &w), "the server's word goes first");
        assert_ne!(state.docs[doc].text.to_string(), was);
        assert_eq!(std::fs::read_to_string(&elsewhere).unwrap(), "main\n");
        // One that leaves the text as it is has been made; one refused has not.
        let same = Fix::Edit { path: path.clone(), version: None, edits: vec![(span, "pu".into())] };
        assert!(state.apply_fixes(vec![same], &Footing::Alone, &w));
        assert!(!state.apply_fixes(vec![Fix::Delete(elsewhere)], &Footing::Alone, &w));
    }

    /// Code moved to a new file: what goes in it is part of making it, and it is
    /// never made over a file that is open.
    #[test]
    fn a_file_a_server_makes_comes_with_what_is_written_in_it() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let (was, path) = (state.docs[doc].text.to_string(), state.docs[doc].path.clone().expect("a file"));
        let span = crate::workers::lsp::Span::default();
        let edit = |path: &Path, text: &str| Fix::Edit { path: path.into(), version: None, edits: vec![(span, text.into())] };
        let made = |path: &Path| Fix::Create { path: path.into(), edits: Vec::new() };
        let new = path.with_file_name("new.rs");
        let fixes = super::language::gathered(vec![edit(&path, "// "), made(&new), edit(&path, "// "), edit(&new, "fn a() {}")]);
        assert_eq!(fixes.len(), 2);
        assert!(matches!(&fixes[1], Fix::Create { path, edits } if *path == new && edits.len() == 1));
        assert!(!state.apply_fixes(vec![edit(&path, "// "), made(&path)], &Footing::Alone, &w));
        assert_eq!(state.docs[doc].text.to_string(), was);
        assert!(state.apply_fixes(fixes, &Footing::Alone, &w));
        assert!(state.win().status.contains("1 file made"), "{}", state.win().status);
    }

    /// A server's "to the end": of a line, whatever column it says, and of the
    /// file, whose last line may have no end of its own.
    #[test]
    fn a_place_past_the_end_is_the_end() {
        let doc = Document::new(None, Rope::from_str("one\r\n𝄞b"));
        assert_eq!(doc.char_of_lsp(0, 99), 3);
        assert_eq!(doc.char_of_lsp(1, 2), 6);
        assert_eq!(doc.char_of_lsp(1, 99), 7);
        assert_eq!(doc.char_of_lsp(2, 0), 7);
    }

    /// A complaint is plain text in a popup that reads markdown.
    #[test]
    fn a_complaint_reads_as_it_was_written() {
        for said in ["__init__ takes *args, not <T> | [a](b)", "`a_b_c` is not `*mut T`_x_", "a stray ` and _this_"] {
            let shown = crate::syntax::markdown::render(&as_written(said), Language::PlainText, None);
            let plain = match said.matches('`').count() % 2 {
                0 => said.replace('`', ""),
                _ => said.to_string(),
            };
            assert_eq!(shown.text.trim(), plain);
        }
    }

    /// Edits that follow a move name the file by where it is going.
    #[test]
    fn an_edit_after_a_move_reaches_the_buffer_that_moves() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let path = state.docs[doc].path.clone().unwrap();
        let folder = path.parent().unwrap().to_path_buf();
        let to = folder.with_file_name("elsewhere");
        let span = crate::workers::lsp::Span { line: 0, character: 0, end_line: 0, end_character: 0 };
        let there = to.join(path.file_name().unwrap());
        let edit = Fix::Edit { path: there, version: None, edits: vec![(span, "// new\n".into())] };
        let fixes = state.before_moves(vec![Fix::Moved { from: folder, to }, edit]);
        assert!(matches!(&fixes[1], Fix::Edit { path: at, .. } if *at == path));
        assert!(state.apply_fixes(fixes[1..].to_vec(), &Footing::Alone, &w));
        assert!(state.docs[doc].text.to_string().starts_with("// new\n"));
    }

    /// What a server would draw stays on the names it is about while they are
    /// typed around, and the next answer replaces it.
    #[test]
    fn hints_and_meanings_move_with_the_text() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str("let foo = bar();\n");
        state.docs[doc].version += 1;
        let request = ask(&mut state, tab, Ask::Hints);
        let hint = crate::workers::lsp::Hint { line: 0, character: 7, label: ": u8".into() };
        state.apply(Action::LspReply { request, reply: LspReply::Hints(vec![hint]) }, &w);
        let request = ask(&mut state, tab, Ask::Tokens);
        let token = |character, length| crate::workers::lsp::Token { line: 0, character, length, scope: "variable" };
        state.apply(Action::LspReply { request, reply: LspReply::Tokens(vec![token(4, 3), token(10, 3)]) }, &w);
        let meant = |state: &AppState| -> Vec<(usize, usize)> {
            state.views[&tab].meant.iter().map(|meant| (meant.start, meant.end)).collect()
        };
        assert_eq!(state.views[&tab].hints, [(7, "foo: u8".to_string())]);
        assert_eq!(meant(&state), [(4, 7), (10, 13)]);
        let caret = |at| vec![Caret { anchor: at, cursor: at, goal_col: None, primary: true }];
        state.views.get_mut(&tab).unwrap().set_carets(caret(7));
        state.apply(Action::Edit { tab, op: EditOp::Insert("t".into()) }, &w);
        assert_eq!(meant(&state), [(4, 8), (11, 14)], "a name typed on is still that name");
        state.apply(Action::Edit { tab, op: EditOp::Insert(" ".into()) }, &w);
        assert_eq!(meant(&state), [(4, 8), (12, 15)], "and one with a space after it is no longer");
        state.views.get_mut(&tab).unwrap().set_carets(caret(0));
        state.apply(Action::Edit { tab, op: EditOp::Insert("x".into()) }, &w);
        assert_eq!(meant(&state), [(5, 9), (13, 16)]);
        assert_eq!(state.views[&tab].hints[0].0, 8);
    }

    /// Another language is another server: the first is done with the file.
    #[test]
    fn a_file_said_to_be_another_language_leaves_its_server() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].language = Language::Rust;
        state.docs[doc].lsp_open = true;
        state.docs[doc].lsp_root = Some("/nowhere".into());
        let version = state.docs[doc].version;
        let complaint = document::Diagnostic {
            said: Default::default(),
            line: 0,
            start_u16: 0,
            end_line: 0,
            end_u16: 1,
            severity: Severity::Error,
            message: String::new(),
            source: None,
            unused: false,
            deprecated: false,
            related: Vec::new(),
            page: None,
        };
        state.docs[doc].diagnostics.accept(version, vec![complaint].into());
        state.apply(Action::SetLanguage(Language::PlainText), &w);
        let doc = &state.docs[doc];
        assert_eq!(doc.language, Language::PlainText);
        assert_ne!(doc.lsp_root.as_deref(), Some(Path::new("/nowhere")));
        assert!(doc.diagnostics.get().is_none_or(|items| items.is_empty()), "what the old one said goes with it");
    }

    /// A rename is two questions with a field between them, and this is the
    /// whole road: the server says what the name is, the field opens on it,
    /// what is typed goes back, and the answer changes the buffer.
    #[test]
    fn a_rename_is_asked_typed_and_applied() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;

        // What `prepareRename` said: the run `main` on the first line.
        let request = ask(&mut state, tab, Ask::Naming);
        state.apply(
            Action::LspReply {
                request,
                reply: LspReply::Naming {
                    span: crate::workers::lsp::Span {
                        line: 0,
                        character: 3,
                        end_line: 0,
                        end_character: 7,
                    },
                    placeholder: String::new(),
                },
            },
            &w,
        );
        let palette = state.win().palette.as_ref().expect("a field to type into");
        assert!(
            matches!(palette.kind, palette::Kind::Rename { .. }),
            "the field, not a list"
        );
        assert_eq!(palette.query(), "main", "opened on the name that is there");

        // Typed into and submitted, which is the field's own road: what is
        // typed *is* the answer.
        let submit = palette.kind.submit("start").expect("a name is an answer");
        assert!(matches!(submit, Action::LspRenameTo { .. }));

        // And what the server answers is applied to the buffer, as one step.
        let request = ask(&mut state, tab, Ask::Rename);
        let edit = |line, from, to, text: &str| {
            (
                crate::workers::lsp::Span {
                    line,
                    character: from,
                    end_line: line,
                    end_character: to,
                },
                text.to_string(),
            )
        };
        // The file this buffer is: `with_a_file` names it, and the name is
        // its own so that two tests saving at once are two files.
        let path = state.docs[doc].path.clone().expect("the buffer's file");
        state.apply(
            Action::LspReply {
                request,
                reply: LspReply::Edits(vec![crate::workers::lsp::Fix::Edit {
                    path,
                    version: None,
                    edits: vec![edit(0, 3, 7, "start")],
                }]),
            },
            &w,
        );
        assert_eq!(state.docs[doc].text.to_string(), "fn start() {}\n");
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(
            state.docs[doc].text.to_string(),
            "fn main() {}\n",
            "one press takes the whole rename back"
        );
    }

    /// A server that leaves what a name is to the editor is not the end of the
    /// rename: the field opens on the word under the caret, which is what a
    /// client without the question would always have done.
    #[test]
    fn a_server_with_no_prepare_rename_still_opens_the_field() {
        let (mut state, w, tab) = with_a_file();
        let request = ask(&mut state, tab, Ask::Naming);
        state.apply(
            Action::LspReply {
                request,
                reply: LspReply::Empty,
            },
            &w,
        );
        let palette = state.win().palette.as_ref().expect("the field opened anyway");
        // `ask` anchors at character 3, which is inside `main`.
        assert_eq!(palette.query(), "main");
        state.win_mut().palette = None;

        // One that says it cannot be renamed says so before a name is typed.
        let request = ask(&mut state, tab, Ask::Naming);
        state.apply(Action::LspReply { request, reply: LspReply::Failed("You cannot rename this element.".into()) }, &w);
        assert!(state.win().palette.is_none());
        assert!(state.win().status.contains("cannot rename"), "{}", state.win().status);
    }

    /// What can be done here is a list to pick from, so it is the palette —
    /// and a row is the offer's *number*, because what an offer is stays with
    /// the worker that was given it.
    #[test]
    fn code_actions_are_a_list_whose_rows_are_the_offers_numbers() {
        let (mut state, w, tab) = with_a_file();
        let request = ask(&mut state, tab, Ask::Actions);
        let offer = |title: &str, kind: &str, preferred| crate::workers::lsp::CodeAction {
            title: title.to_string(),
            kind: kind.to_string(),
            preferred,
            disabled: None,
        };
        state.apply(
            Action::LspReply {
                request,
                reply: LspReply::Actions(vec![
                    offer("extract into function", "refactor.extract", false),
                    offer("import HashMap", "quickfix", true),
                ]),
            },
            &w,
        );
        let palette = state.win().palette.as_ref().expect("a list of offers");
        assert_eq!(palette.rows().len(), 2);
        assert_eq!(palette.rows()[1].caption, "quickfix: import HashMap");
        assert_eq!(palette.selected, 1, "the server's own pick is where it opens");
        let refused = crate::workers::lsp::CodeAction { disabled: Some("no".into()), ..offer("inline", "refactor.inline", true) };
        let opened = palette::Palette::actions(tab, 0, &[refused.clone(), offer("extract", "refactor.extract", false)]);
        assert!(opened.rows()[0].caption.contains("extract") && opened.rows()[1].caption.contains("inline"), "it is after what can be");
        assert_eq!(opened.selected, 0, "never on one it says it cannot do");
        match palette.rows()[1].action() {
            Action::LspInvoke { answer, index, .. } => {
                assert_eq!((answer, index), (request, 1), "the offer it came in, by number");
            }
            _ => panic!("a row runs the offer"),
        }
        let request = ask(&mut state, tab, Ask::Actions);
        state.win_mut().palette = None;
        state.apply(Action::LspReply { request, reply: LspReply::Actions(vec![refused.clone()]) }, &w);
        assert!(state.win().palette.is_none(), "a list of what cannot be done is none");
    }

    /// Ctrl+S is a file written, whatever the server does about laying it out
    /// first. The formatter stands between the key and the write, and every
    /// way that round trip can end has to end in the file being written.
    #[test]
    fn format_on_save_never_loses_the_save() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let path = state.docs[doc].path.clone().unwrap();
        // On, with the server allowed and no formatter of the project's
        // named — which is what makes the language server the one that
        // answers.
        let settings = crate::user::format::Format {
            on_save: true,
            language_server: true,
            formatters: Vec::new(),
            ..Default::default()
        };
        state.format_settings = std::sync::Arc::new(settings);

        // The question goes out and nothing is written yet: what is written is
        // to be the formatted text.
        state.apply(Action::Save { format: true }, &w);
        assert!(!state.is_saving(&path), "waiting on the formatter");
        let waiting = *state
            .asks
            .iter()
            .find(|(_, ask)| ask.save)
            .map(|(id, _)| id)
            .expect("a formatting question with a save behind it");

        // The server refuses, or is not there, or answers about text that has
        // moved on. The file is written all the same.
        state.apply(
            Action::LspReply {
                request: waiting,
                reply: LspReply::Failed("no server for Rust".into()),
            },
            &w,
        );
        assert!(state.is_saving(&path), "the save happened anyway");
    }

    /// Save As is the ordinary save with a different name on the front: the
    /// buffer moves to the new path and is then written the way Ctrl+S writes
    /// it — through the formatter, and through `FileSaved` afterwards. It used
    /// to write the file on the dialog's own thread, which made it the one
    /// save that skipped both.
    #[test]
    fn save_as_is_the_ordinary_save() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        // An untitled buffer, so this is the half of Save As with no old path.
        if let Some(document) = state.docs.get_mut(doc) {
            document.path = None;
        }
        state.format_settings = std::sync::Arc::new(crate::user::format::Format {
            on_save: true,
            ..Default::default()
        });
        let path = crate::testing::temp_path("saved-as.rs");
        state.apply(Action::SavedAs { doc, path: path.clone(), close: None }, &w);

        assert_eq!(state.docs[doc].path.as_deref(), Some(path.as_path()), "it moved there");
        assert_eq!(state.formats.len(), 1, "and went through the formatter");
        assert!(!state.is_saving(&path), "which the write is waiting on");

        // And every road out of that still writes it.
        let request = *state.formats.keys().next().unwrap();
        state.apply(
            Action::LaidOut { request, laid: crate::workers::format::Laid::Unchanged },
            &w,
        );
        assert!(state.is_saving(&path), "the save happened");
    }

    /// An untitled tab saved on its way out waits for the write like any other
    /// — so a write that fails leaves the tab, and the work in it, where it
    /// was. It used to be closed the moment the dialog answered.
    #[test]
    fn a_tab_saved_on_its_way_out_waits_for_the_write() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        if let Some(document) = state.docs.get_mut(doc) {
            document.path = None;
        }
        let path = crate::testing::temp_path("saved-as-closing.txt");
        state.apply(Action::SavedAs { doc, path: path.clone(), close: Some(tab) }, &w);
        assert_eq!(
            state.close_after_save.get(&path).map(|views| views.as_slice()),
            Some([tab].as_slice()),
            "the tab is waiting on the write"
        );
        assert!(state.win().tabs.iter().any(|t| t.id == tab), "and is still open");
    }

    /// A formatter the project names answers before the language server does:
    /// it is what the project's own build runs, and it reads the project's own
    /// config.
    #[test]
    fn the_projects_own_formatter_answers_first() {
        let (mut state, w, _tab) = with_a_file();
        state.format_settings = std::sync::Arc::new(crate::user::format::Format {
            on_save: true,
            ..Default::default()
        });
        // A `.rs` file, and the shipped table names `rustfmt` for one.
        state.apply(Action::Save { format: true }, &w);
        assert_eq!(state.formats.len(), 1, "the project's own tool was asked");
        assert!(!state.asks.values().any(|ask| ask.save), "and the server was not");
    }

    /// Two Ctrl+S in the time one formatter takes is one save. A second job
    /// would be a second subprocess over text the first is about to change,
    /// and the later answer would land on a document the other had moved.
    #[test]
    fn two_saves_in_one_round_trip_are_one() {
        let (mut state, w, _tab) = with_a_file();
        state.format_settings = std::sync::Arc::new(crate::user::format::Format {
            on_save: true,
            ..Default::default()
        });
        state.apply(Action::Save { format: true }, &w);
        state.apply(Action::Save { format: true }, &w);
        assert_eq!(state.formats.len(), 1, "one job, not two");
        assert!(state.saving.is_empty(), "and nothing written before it is laid out");

        // Laid out by name when Ctrl+S came: written once that is done.
        let (mut state, w, tab) = with_a_file();
        state.format_settings = std::sync::Arc::new(crate::user::format::Format { on_save: true, ..Default::default() });
        state.apply(Action::LayOut { view: tab }, &w);
        state.apply(Action::Save { format: true }, &w);
        assert!(state.formats.len() == 1 && state.saving.is_empty());
        let request = *state.formats.keys().next().unwrap();
        state.apply(Action::LaidOut { request, laid: crate::workers::format::Laid::Unchanged }, &w);
        assert_eq!(state.saving.len(), 1);
    }

    /// What a server has nothing against, another may still complain of.
    #[test]
    fn a_server_takes_back_only_its_own_complaints() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let path = crate::testing::temp_path("shared-by-two.ts");
        let by = |name: &str| (name.to_string(), None);
        let say = |state: &mut AppState, name: &str, items: Vec<document::Diagnostic>| {
            let said = document::Channel::Pushed;
            state.apply(Action::Diagnostics { by: by(name), path: path.clone(), version: None, said, items }, &w);
            state.elsewhere.len()
        };
        let item = complaint(0, Severity::Error, "wrong");
        assert_eq!(say(&mut state, "one", vec![item]), 1);
        assert_eq!(say(&mut state, "two", Vec::new()), 1);
        assert_eq!(say(&mut state, "one", Vec::new()), 0);
    }

    /// Two views of one file are one buffer (the fourth rule), so two of them
    /// saving is one rope laid out once.
    ///
    /// Keyed by the document and not by the view: a second job would be a
    /// second subprocess over text the first one is about to change, and the
    /// later of the two answers would land on a document the other had already
    /// moved.
    #[test]
    fn two_views_of_one_document_are_one_format() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        // A second tab onto the same rope — its own carets and scroll, the
        // same buffer.
        state.open_doc_tab(doc);
        assert_eq!(state.win().tabs.len(), 2);
        assert_eq!(state.views.values().filter(|view| view.doc == doc).count(), 2);
        state.format_settings = std::sync::Arc::new(crate::user::format::Format {
            on_save: true,
            ..Default::default()
        });

        state.win_mut().active_tab = Some(0);
        state.apply(Action::Save { format: true }, &w);
        state.win_mut().active_tab = Some(1);
        state.apply(Action::Save { format: true }, &w);
        assert_eq!(state.formats.len(), 1, "one buffer, one formatter running over it");
    }

    /// Ctrl+S is a file written, whatever a formatter of the project's does —
    /// missing, refusing, killed at the budget, or answering about text that
    /// has since been typed over.
    #[test]
    fn laying_out_never_loses_the_save() {
        use crate::workers::format::Laid;
        let ways = [
            Laid::Declined(Some("prettier".into())),
            Laid::Declined(None),
            Laid::Failed("gave up after 5000ms".into()),
            Laid::Unchanged,
        ];
        for way in ways {
            let (mut state, w, tab) = with_a_file();
            let doc = state.views[&tab].doc;
            let path = state.docs[doc].path.clone().unwrap();
            state.format_settings = std::sync::Arc::new(crate::user::format::Format {
                on_save: true,
                // Nothing behind the formatters either, so a declined answer
                // has nowhere left to go and must write.
                language_server: false,
                ..Default::default()
            });
            state.apply(Action::Save { format: true }, &w);
            let request = *state.formats.keys().next().expect("a job with a save behind it");
            assert!(!state.is_saving(&path), "waiting on the formatter");
            state.apply(Action::LaidOut { request, laid: way }, &w);
            assert!(state.is_saving(&path), "the save happened anyway");
        }

        // And the one that is not the formatter's fault: the answer describes
        // text the user has since typed over. The edits are dropped and the
        // file is written as it now stands.
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let path = state.docs[doc].path.clone().unwrap();
        state.format_settings = std::sync::Arc::new(crate::user::format::Format {
            on_save: true,
            language_server: false,
            ..Default::default()
        });
        state.apply(Action::Save { format: true }, &w);
        let request = *state.formats.keys().next().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Insert("x".into()) }, &w);
        let before = state.docs[doc].text.to_string();
        state.apply(
            Action::LaidOut {
                request,
                laid: Laid::Edits(vec![crate::workers::format::Splice {
                    start: 0,
                    end: 2,
                    text: "NO".into(),
                }]),
            },
            &w,
        );
        assert_eq!(state.docs[doc].text.to_string(), before, "stale edits are dropped");
        assert!(state.is_saving(&path), "and the save happened anyway");
    }

    /// A formatter ends every file with a newline, and one that is not to have
    /// it is laid out without: by a program or a server, saving or by name.
    #[test]
    fn a_formatter_adds_no_final_newline_where_it_is_off() {
        use crate::user::settings::AutoEdits;
        use crate::workers::format::{Laid, splices};
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let lay = |state: &mut AppState, before: &str, after: &str| {
            let document = state.docs.get_mut(doc).unwrap();
            document.syntax = Some("Odd".into());
            let len = document.len_chars();
            document.apply_edits(&[Edit { start: 0, removed: document.text.to_string(), inserted: before.into() }]);
            assert!(len > 0 && document.text == before);
            state.apply(Action::LayOut { view: tab }, &w);
            let request = *state.formats.keys().next().expect("a job");
            state.apply(Action::LaidOut { request, laid: Laid::Edits(splices(before, after)) }, &w);
            state.docs[doc].text.to_string()
        };
        assert_eq!(lay(&mut state, "a\nb", "a\nb\n"), "a\nb\n", "on, it is the formatter's");
        state.toggle_auto_edit("Odd".into(), AutoEdits::FINAL_NEWLINE.into());
        assert_eq!(lay(&mut state, "a\nb", "a\nb\n"), "a\nb");
        assert_eq!(lay(&mut state, "a\nb  ", "a\nb\n"), "a\nb");
        assert_eq!(lay(&mut state, "a\r\n*  b", "a\r\n\r\n- b\r\n"), "a\r\n\r\n- b");
        assert_eq!(lay(&mut state, "a\n*  b\n", "a\n\n- b\n"), "a\n\n- b\n", "one that is there stays");

        // A server's one small edit, which nothing else would look into.
        state.format_settings = std::sync::Arc::new(crate::user::format::Format {
            language_server: true,
            formatters: Vec::new(),
            ..Default::default()
        });
        let document = state.docs.get_mut(doc).unwrap();
        document.apply_edits(&[Edit { start: 0, removed: document.text.to_string(), inserted: "b".into() }]);
        let path = document.path.clone().unwrap();
        let request = ask(&mut state, tab, Ask::Format);
        let end = crate::workers::lsp::Span { line: 0, character: 1, end_line: 0, end_character: 1 };
        let edit = Fix::Edit { path, version: None, edits: vec![(end, "\n".into())] };
        state.apply(Action::LspReply { request, reply: LspReply::Edits(vec![edit]) }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "b", "it waits to be looked into");
        assert_eq!(state.formats.len(), 1);
    }

    /// Off in one language and on again, and a save does as it says.
    #[test]
    fn a_language_can_be_saved_without_formatting() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs.get_mut(doc).unwrap().syntax = Some("Rust".into());
        state.format_settings = std::sync::Arc::new(crate::user::format::Format { on_save: true, ..Default::default() });
        let row = Command::ToggleSyntaxFormat { syntax: None };
        assert_eq!(row.checked(&state), Some(true));
        state.apply(row.to_action(&state).unwrap(), &w);
        assert_eq!(row.checked(&state), Some(false));
        assert_eq!(state.format_settings.not_on_save, ["Rust"]);
        assert!(state.format_settings.is_on_save(Some("Markdown")));
        state.apply(Action::Save { format: true }, &w);
        assert!(state.formats.is_empty(), "written as it is");
        state.apply(row.to_action(&state).unwrap(), &w);
        assert!(state.format_settings.not_on_save.is_empty());
        state.apply(Action::Save { format: true }, &w);
        assert_eq!(state.formats.len(), 1);
    }

    /// What a formatter changed is one undo step, and every caret rides it —
    /// the one after the change moves with the text rather than staying at an
    /// offset that has moved underneath it.
    #[test]
    fn the_carets_ride_what_a_formatter_changed() {
        use crate::workers::format::{Laid, Splice};
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        assert_eq!(state.docs[doc].text.to_string(), "fn main() {}\n");
        // A caret at the end of the line, past where the change lands.
        if let Some(view) = state.views.get_mut(&tab) {
            view.set_carets(vec![Caret { cursor: 12, anchor: 12, goal_col: None, primary: true }]);
        }
        state.format_settings = std::sync::Arc::new(crate::user::format::Format {
            on_save: false,
            ..Default::default()
        });
        state.apply(Action::LayOut { view: tab }, &w);
        let request = *state.formats.keys().next().expect("a job");
        state.apply(
            Action::LaidOut {
                request,
                // `fn main() {}` -> `fn  main() {}`: two characters in, one
                // character longer.
                laid: Laid::Edits(vec![Splice { start: 2, end: 3, text: "  ".into() }]),
            },
            &w,
        );
        assert_eq!(state.docs[doc].text.to_string(), "fn  main() {}\n");
        assert_eq!(state.views[&tab].cursor(), 13, "the caret came with it");
        // One press takes the whole laying out back.
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "fn main() {}\n");
    }

    /// A file the project names no formatter for is the language server's, and
    /// it is asked exactly as it always was.
    #[test]
    fn a_file_with_no_formatter_falls_to_the_server() {
        let (mut state, w, _tab) = with_a_file();
        state.format_settings = std::sync::Arc::new(crate::user::format::Format {
            on_save: true,
            language_server: true,
            formatters: Vec::new(),
            ..Default::default()
        });
        state.apply(Action::Save { format: true }, &w);
        assert!(state.formats.is_empty(), "nothing of the project's to run");
        assert!(state.asks.values().any(|ask| ask.save), "the server was asked");
    }

    /// The way past the setting, for the one file the formatter would be wrong
    /// about: the file is written straight out, with no question asked and
    /// nothing to wait for.
    #[test]
    fn a_save_without_formatting_never_asks_the_formatter() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let path = state.docs[doc].path.clone().unwrap();
        let settings = crate::user::format::Format {
            on_save: true,
            formatters: Vec::new(),
            ..Default::default()
        };
        state.format_settings = std::sync::Arc::new(settings);

        state.apply(Action::Save { format: false }, &w);
        assert!(state.is_saving(&path), "written as it stands");
        assert!(!state.asks.values().any(|ask| ask.save), "nothing was asked");
        assert!(state.formats.is_empty(), "and nothing was dispatched either");
    }

    fn ask(state: &mut AppState, view: TabId, kind: Ask) -> u64 {
        let doc = state.views[&view].doc;
        let version = state.docs[doc].version;
        // What the query would have carried: a popup keeps it, and a word in
        // the answer is chased from it.
        let asked = state.docs[doc].path.clone().map(|path| popup::Asked {
            root: state.query_root(doc, &path, Language::JavaScript),
            path,
            line: 0,
            character: 3,
            language: state.docs[doc].language,
        });
        state.file(PendingAsk { asked, ..PendingAsk::new(kind, view, 3, doc, version) })
    }

    /// What TypeScript leaves out of a hover is read from the comment above the
    /// declaration: out of the buffer where that is open, or off the disk.
    #[test]
    fn a_hover_says_what_the_comment_it_came_from_says() {
        let said = "```typescript\nfunction f(a?: number): void\n```\nDoes.\n\n*@param* `a` — one";
        let source = "/**\n * Does.\n * @param {number} [a=1] one\n */\nexport function f(a) {}\n";
        let elsewhere = crate::testing::temp_path("declared-elsewhere.js");
        for open in [true, false] {
            let (mut state, w, tab) = with_a_file();
            let doc = state.views[&tab].doc;
            state.docs[doc].language = Language::JavaScript;
            state.docs[doc].text = Rope::from_str(source);
            let here = state.docs[doc].path.clone().unwrap();
            let request = ask(&mut state, tab, Ask::Hover);
            state.apply(Action::LspReply { request, reply: LspReply::Hover(said.into()) }, &w);
            assert!(state.win().popups.is_empty(), "shown before the comment was looked for");
            let waiting = |state: &AppState| *state.asks.iter().find(|(_, a)| a.hovered.is_some()).expect("nothing is waiting").0;
            let path = if open { here } else { elsewhere.clone() };
            let request = waiting(&state);
            state.apply(Action::LspReply { request, reply: LspReply::Locations(vec![crate::workers::lsp::Loc { path, line: 4, character: 16 }]) }, &w);
            if !open {
                let comment = Some("\n * Does.\n * @param {number} [a=1] one\n ".to_string());
                let request = waiting(&state);
                state.apply(Action::CommentFound { request, comment }, &w);
            }
            let popup = state.win().popups[0].id;
            let text = state.docs[state.views[&popup].doc].text.to_string();
            assert!(text.ends_with("\n\n@param {number} [a=1] one"), "{text}");
            assert!(state.asks.is_empty());
        }
        // A server that does not know where it is still said what it is.
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].language = Language::JavaScript;
        let request = ask(&mut state, tab, Ask::Hover);
        state.apply(Action::LspReply { request, reply: LspReply::Hover(said.into()) }, &w);
        let request = *state.asks.keys().next().unwrap();
        state.apply(Action::LspReply { request, reply: LspReply::Empty }, &w);
        assert_eq!(state.win().popups.len(), 1);
    }

    /// A popup is as tall as its answer up to the tallest one may be, however
    /// far down the lines that wrap are and whatever air a line is given.
    #[test]
    fn a_popup_is_no_taller_than_its_answer_or_the_limit() {
        let height = |answer: &str, limit: Option<f32>, spacing: f32| {
            let (mut state, w, tab) = with_a_file();
            let request = ask(&mut state, tab, Ask::Hover);
            state.apply(Action::LspReply { request, reply: LspReply::Hover(answer.into()) }, &w);
            state.metrics_mut().line_spacing = spacing;
            state.metrics_mut().popup_max_height = 300.0;
            state.metrics_mut().popup_height = limit;
            let (actions, ctx) = render_with(&state, Vec::new());
            let popup = state.win().popups[0].id;
            for action in actions {
                state.apply(action, &w);
            }
            let area = ctx.memory(|m| m.area_rect(egui::Id::unique(("popup", popup)))).unwrap();
            (area.height(), state.max_scroll_line(popup) > 0.0)
        };
        let code = format!("```rust\n{}```\n\n{}", "a\n".repeat(45), "some words that wrap ".repeat(40));
        let (tall, scrolls) = height(&code, None, 0.0);
        assert!((299.0..=303.0).contains(&tall) && scrolls, "{tall}");
        let (taller, scrolls) = height(&code, Some(500.0), 0.0);
        assert!((499.0..=503.0).contains(&taller) && scrolls, "{taller}");
        let few = "one\n\ntwo\n\nthree";
        let (short, scrolls) = height(few, Some(500.0), 0.0);
        assert!(short < 200.0 && !scrolls, "{short}");
        let (airy, scrolls) = height(few, None, 6.0);
        assert!((airy - short - 5.0 * 6.0).abs() < 1.0 && !scrolls, "{airy} {short}");
    }

    #[test]
    fn dragging_a_popup_says_how_big_any_may_get() {
        let (mut state, w, _, view, _) = with_an_answer("words", "words");
        state.apply(Action::ResizePopup { view, w: None, h: Some(210.0), above: true }, &w);
        let popup = &state.win().popups[0];
        assert_eq!((popup.width, popup.above), (None, Some(true)));
        assert_eq!((state.metrics().popup_width, state.metrics().popup_height), (None, Some(210.0)));
        state.apply(Action::ResizePopup { view, w: Some(300.0), h: None, above: true }, &w);
        assert_eq!((state.metrics().popup_width, state.metrics().popup_height), (Some(300.0), Some(210.0)));
    }

    /// A hover answer becomes a popup: a read-only document of its own, a view
    /// of its own in the same map tabs use, and a fenced signature that kept
    /// the language it was tagged with.
    #[test]
    fn a_hover_reply_opens_a_popup_that_is_an_editor() {
        let (mut state, w, tab) = with_a_file();
        let request = ask(&mut state, tab, Ask::Hover);
        state.apply(
            Action::LspReply {
                request,
                reply: LspReply::Hover("```rust\nfn main()\n```\n\nThe entry point.".into()),
            },
            &w,
        );

        assert_eq!(state.win().popups.len(), 1);
        let popup = &state.win().popups[0];
        assert_eq!(popup.origin, tab);
        assert_eq!(popup.anchor, 3);
        // It is a view like any other: the keyboard follows it, and the editor
        // widget finds it exactly where it finds a tab's.
        assert_eq!(state.focus(), Some(popup.id));
        let doc = &state.docs[state.views[&popup.id].doc];
        assert!(doc.read_only);
        // The fence markers are gone and the code kept its own language: the
        // signature is Rust and the prose around it is no language's.
        assert_eq!(doc.text.to_string(), "fn main()\n\nThe entry point.");
        assert_eq!(doc.segments[0].language, Language::Rust);
        assert_eq!(doc.segments[1].language, Language::PlainText);
        // And it is not a tab.
        assert_eq!(state.win().tabs.len(), 1);
    }

    /// A hover popup showing an answer, and the word in it to point at next.
    fn with_an_answer(markdown: &str, word: &str) -> (AppState, Workers, TabId, TabId, usize) {
        let (mut state, w, tab) = with_a_file();
        let request = ask(&mut state, tab, Ask::Hover);
        state.apply(
            Action::LspReply { request, reply: LspReply::Hover(markdown.into()) },
            &w,
        );
        let popup = state.win().popups[0].id;
        let doc = state.views[&popup].doc;
        let at = state.docs[doc].text.to_string().find(word).unwrap();
        (state, w, tab, popup, at)
    }

    /// The question in flight of this kind, and what it is chasing.
    fn chasing(state: &AppState, kind: Ask) -> (u64, Chase) {
        let (id, ask) = state
            .asks
            .iter()
            .find(|(_, ask)| ask.kind == kind)
            .unwrap_or_else(|| panic!("no {} question was asked", kind.label()));
        (*id, ask.chase.clone().expect("it is a step of a chase"))
    }

    /// A type named inside an answer has no position — the answer is text this
    /// editor composed — so pointing at it is chased to where that name is
    /// really written: where did this answer come from, and where in *that*
    /// file is the word.
    #[test]
    fn a_word_in_an_answer_is_chased_to_where_it_is_written() {
        let (mut state, w, tab, popup, at) =
            with_an_answer("```rust
fn main(el: DOMElement)
```", "DOMElement");

        // The pointer resting on the type, inside the popup.
        state.apply(
            Action::LspQuery { view: popup, kind: Ask::Hover, at: Some(at + 3), auto: true },
            &w,
        );
        // Not "no file": the question became where the answer came from, asked
        // of the real file at the word the popup is about — never at the
        // position under the pointer, which is a place in composed text.
        let (request, chase) = chasing(&state, Ask::Definition);
        assert_eq!(chase.word, "DOMElement");
        assert_eq!((chase.view, chase.anchor), (popup, at));
        // Asked at the place the popup remembers being the answer to — the
        // word in the real file — and not at the position under the pointer,
        // which is a place in text this editor composed.
        let asked = state.asks[&request].asked.clone().expect("a place");
        assert_eq!(asked, state.popup_asked(popup).expect("the popup's own"));
        assert_eq!(asked.path, state.docs[state.views[&tab].doc].path.clone().expect("its file"));
        assert_eq!((asked.line, asked.character), (0, 3));

        // The declaration it was composed out of, in a file nobody has open:
        // the word is looked for in the lines at it, which is a read.
        let declared = crate::testing::temp_root().join("does-not-need-to-exist-either.rs");
        state.apply(
            Action::LspReply {
                request,
                reply: LspReply::Locations(vec![crate::workers::lsp::Loc {
                    path: declared.clone(),
                    line: 41,
                    character: 3,
                }]),
            },
            &w,
        );
        assert!(!state.asks.values().any(|a| a.kind == Ask::Definition));
        let (read, chase) = state.chases.iter().next().expect("the file is being read");
        assert_eq!(chase.word, "DOMElement");
        let read = *read;

        // And where it turned out to be written is what is hovered — with the
        // answer set to hang off the word in the popup that was pointed at,
        // not off anything in the file it was found in.
        state.apply(
            Action::WordLocated { request: read, path: declared, at: Some((43, 9)) },
            &w,
        );
        assert!(state.chases.is_empty());
        let hover = state
            .asks
            .values()
            .find(|a| a.kind == Ask::Hover)
            .expect("a hover at the declaration");
        assert_eq!((hover.view, hover.anchor), (popup, at));
        assert!(hover.auto, "the pointer asked, so the answer takes no keyboard");
    }

    /// A type TypeScript would not resolve where it is written is hovered where
    /// it is declared, and the answer that says nothing is shown only when that
    /// says no more. A popup's word is found in the comment above the name.
    #[test]
    fn a_type_that_was_not_resolved_is_asked_about_where_it_is_declared() {
        let source = "/**\n * @template {DOMElement} T\n * @returns {T}\n */\nexport const ref = () => 1\n";
        let nothing = "```typescript\ntype DOMElement = /*unresolved*/ any\n```";
        let there = "```typescript\ntype DOMElement = HTMLElement\n```";
        for (last, shown) in [
            (LspReply::Hover(there.into()), "type DOMElement = HTMLElement"),
            (LspReply::Hover(nothing.into()), "type DOMElement = /*unresolved*/ any"),
            (LspReply::Empty, "type DOMElement = /*unresolved*/ any"),
        ] {
            let (mut state, w, tab, popup, at) = with_an_answer("```rust\nref: DOMElement\n```", "DOMElement");
            let file = state.views[&tab].doc;
            state.docs[file].text = Rope::from_str(source);
            state.docs[file].language = Language::JavaScript;
            let composed = state.views[&popup].doc;
            state.docs[composed].language = Language::JavaScript;
            state.win_mut().popups[0].asked.as_mut().unwrap().language = Language::JavaScript;
            let path = state.docs[file].path.clone().unwrap();
            state.apply(Action::LspQuery { view: popup, kind: Ask::Hover, at: Some(at + 3), auto: true }, &w);
            let (request, _) = chasing(&state, Ask::Definition);
            let loc = |path: &Path, line, character| LspReply::Locations(vec![crate::workers::lsp::Loc { path: path.into(), line, character }]);
            state.apply(Action::LspReply { request, reply: loc(&path, 4, 13) }, &w);
            // The one question about the word, and where it is now being asked.
            let hovering = |state: &AppState| {
                let (id, ask) = state.asks.iter().find(|(_, a)| a.kind == Ask::Hover).expect("no hover");
                let asked = ask.asked.clone().unwrap();
                (*id, asked.path, (asked.line, asked.character))
            };
            let (request, asked, place) = hovering(&state);
            assert_eq!((asked, place), (path, (1, 14)));
            state.apply(Action::LspReply { request, reply: LspReply::Hover(nothing.into()) }, &w);
            assert_eq!(state.win().popups.len(), 1, "shown before its declaration was asked about");
            let declared = crate::testing::temp_path("types.d.ts");
            let (request, ..) = hovering(&state);
            state.apply(Action::LspReply { request, reply: loc(&declared, 68, 5) }, &w);
            let (request, asked, place) = hovering(&state);
            assert_eq!((asked, place), (declared, (68, 5)));
            state.apply(Action::LspReply { request, reply: last }, &w);
            let answer = state.win().popups.last().unwrap().id;
            assert_ne!(answer, popup);
            assert_eq!(state.docs[state.views[&answer].doc].text.to_string(), shown);
            assert!(state.asks.is_empty());
        }
    }

    /// A name the declaration does not mention is not the end of it: the
    /// project is asked what it declares under that name. A query matches
    /// loosely, so the one that *is* the word is the one taken.
    #[test]
    fn a_word_no_declaration_mentions_is_asked_of_the_project() {
        let (mut state, w, _tab, popup, at) =
            with_an_answer("```rust
fn main(el: DOMElement)
```", "DOMElement");
        state.apply(
            Action::LspQuery { view: popup, kind: Ask::Hover, at: Some(at + 3), auto: true },
            &w,
        );
        let (request, _) = chasing(&state, Ask::Definition);

        // A server that will not say where the answer came from.
        state.apply(Action::LspReply { request, reply: LspReply::Empty }, &w);
        let (request, chase) = chasing(&state, Ask::Named);
        assert_eq!(chase.word, "DOMElement");

        let loc = |name: &str| crate::workers::lsp::Loc {
            path: PathBuf::from(format!("/tmp/{name}.rs")),
            line: 0,
            character: 0,
        };
        let file = loc("element").path;
        let declared = |name: &str, loc| crate::workers::lsp::Declared {
            name: name.into(),
            kind: 12,
            container: String::new(),
            loc,
        };
        state.apply(
            Action::LspReply {
                request,
                reply: LspReply::Named(vec![
                    declared("DOMElementList", loc("list")),
                    declared("DOMElement", loc("element")),
                ]),
            },
            &w,
        );
        // Where a declaration starts is not where its name is.
        let read = *state.chases.keys().next().expect("the declaration is read for the name");
        state.apply(Action::WordLocated { request: read, path: file.clone(), at: Some((0, 13)) }, &w);
        let hover = state
            .asks
            .values()
            .find(|a| a.kind == Ask::Hover)
            .expect("a hover at what the project declares under that name");
        assert_eq!((hover.view, hover.anchor), (popup, at));
        assert_eq!(hover.asked.as_ref().map(|asked| (&asked.path, asked.character)), Some((&file, 13)));
    }

    /// A declaration that turns out not to hold its own name is the end of it,
    /// not a reason to ask by name again.
    #[test]
    fn a_word_is_looked_for_by_name_once() {
        let (mut state, w, _, popup, at) = with_an_answer("```rust\nfn main(el: DOMElement)\n```", "DOMElement");
        state.apply(Action::LspQuery { view: popup, kind: Ask::Hover, at: Some(at + 3), auto: true }, &w);
        let (request, _) = chasing(&state, Ask::Definition);
        state.apply(Action::LspReply { request, reply: LspReply::Empty }, &w);
        let (request, _) = chasing(&state, Ask::Named);
        let loc = crate::workers::lsp::Loc { path: "/tmp/made-by-a-macro.rs".into(), line: 0, character: 0 };
        let found = crate::workers::lsp::Declared { name: "DOMElement".into(), kind: 12, container: String::new(), loc: loc.clone() };
        state.apply(Action::LspReply { request, reply: LspReply::Named(vec![found]) }, &w);
        let read = *state.chases.keys().next().expect("read");
        state.apply(Action::WordLocated { request: read, path: loc.path, at: None }, &w);
        assert!(state.asks.is_empty() && state.chases.is_empty());
    }

    /// What a view put on the screen is the popup it opened *and* everything
    /// opened from that — which is what the pointer is asked about before a
    /// popup is taken down. A hover in an answer opens a box reaching past the
    /// edges of the one it came from, and the pointer crossing into it used to
    /// read as the pointer leaving.
    #[test]
    fn the_chain_a_view_put_up_is_the_popup_and_what_it_opened() {
        let (mut state, w, tab) = with_a_file();
        let answer = |state: &mut AppState, origin: TabId, w: &Workers| {
            let doc = state.docs.insert(Document::composed(
                "hover".into(),
                Rope::from_str("what it is\n"),
                Language::Rust,
                Vec::new(),
            ));
            let view = state.new_view(doc);
            let opening = Opening {
                overloads: None,
                origin,
                anchor: 3,
                kind: PopupKind::Hover,
                transient: true,
                asked: None,
            };
            state.open_popup(view, opening, w);
            state.win().popups.last().expect("a popup").id
        };
        let first = answer(&mut state, tab, &w);
        let second = answer(&mut state, first, &w);

        let ids = |chain: &[popup::Popup]| chain.iter().map(|p| p.id).collect::<Vec<_>>();
        assert_eq!(ids(state.popup_chain(tab)), vec![first, second]);
        assert_eq!(ids(state.popup_chain(first)), vec![second]);
        assert!(state.popup_chain(second).is_empty());
        // And the one hanging off the view is still just the one.
        assert_eq!(state.popup_for(tab).map(|p| p.id), Some(first));
    }

    /// The chase does not stop at the second popup. An answer remembers the
    /// question it answered, so the answer *to that* has one too — and a word
    /// in it is chased from there, however deep the reading goes.
    #[test]
    fn an_answer_to_an_answer_is_chased_the_same_way() {
        let (mut state, w, _tab, first, at) =
            with_an_answer("```rust\nfn main(el: DOMElement)\n```", "DOMElement");
        state.apply(
            Action::LspQuery { view: first, kind: Ask::Hover, at: Some(at + 3), auto: true },
            &w,
        );
        let (request, _) = chasing(&state, Ask::Definition);
        let declared = crate::testing::temp_root().join("does-not-need-to-exist-either.rs");
        state.apply(
            Action::LspReply {
                request,
                reply: LspReply::Locations(vec![crate::workers::lsp::Loc {
                    path: declared.clone(),
                    line: 41,
                    character: 3,
                }]),
            },
            &w,
        );
        let read = *state.chases.keys().next().expect("the file is being read");
        state.apply(
            Action::WordLocated { request: read, path: declared.clone(), at: Some((43, 9)) },
            &w,
        );

        // The answer to that: a second popup, hanging off the first, which
        // remembers where it was asked. No fences, so no formatter round trip
        // stands between the reply and the box.
        let (request, _) = state
            .asks
            .iter()
            .find(|(_, ask)| ask.kind == Ask::Hover)
            .map(|(id, ask)| (*id, ask.view))
            .expect("a hover at the declaration");
        state.apply(
            Action::LspReply {
                request,
                reply: LspReply::Hover("struct DOMElement, holding a RawNode".into()),
            },
            &w,
        );
        let second = state.win().popups.last().expect("a second popup").id;
        assert_ne!(second, first);
        assert_eq!(state.win().popups.len(), 2, "hanging off the first, not replacing it");
        let place = state.popup_asked(second).expect("it remembers where it was asked");
        assert_eq!((place.path.clone(), place.line, place.character), (declared, 43, 9));

        // And a word in *it* is chased from there — the second popup hangs off
        // a popup, which has no position in any file to work one out from.
        let doc = state.views[&second].doc;
        let inner = state.docs[doc].text.to_string().find("RawNode").unwrap();
        state.apply(
            Action::LspQuery { view: second, kind: Ask::Hover, at: Some(inner + 2), auto: true },
            &w,
        );
        let (request, chase) = chasing(&state, Ask::Definition);
        assert_eq!(chase.word, "RawNode");
        assert_eq!(chase.view, second);
        assert_eq!(state.asks[&request].asked.as_ref(), Some(&place));
    }

    /// The row of asks under an answer asks about the thing the answer is
    /// about — including under an answer that hangs off another answer, where
    /// the view it hangs off has no position in any file.
    #[test]
    fn the_asks_under_an_answer_ask_where_it_was_asked() {
        let (mut state, w, _tab, popup, _at) =
            with_an_answer("fn main(el: DOMElement)", "DOMElement");
        let place = state.popup_asked(popup).expect("it remembers where it was asked");

        state.apply(
            Action::LspQuery { view: popup, kind: Ask::Definition, at: None, auto: false },
            &w,
        );
        let (_, ask) = state
            .asks
            .iter()
            .find(|(_, ask)| ask.kind == Ask::Definition)
            .expect("the button asked");
        assert_eq!(ask.asked.as_ref(), Some(&place));
        assert!(ask.chase.is_none(), "somebody asked for it; it is not a step of anything");
    }

    /// The whole road a chase takes: the popup, the chase, and the popup after
    /// it.
    #[test]
    fn a_chase_ends_in_a_second_popup() {
        let (mut state, w, tab) = with_a_file();
        let request = ask(&mut state, tab, Ask::Hover);
        let signature = "```rust\nfn write(v: T) -> SignalChanged\n```";
        state.apply(
            Action::LspReply { request, reply: LspReply::Hover(signature.into()) },
            &w,
        );

        let first = state.win().popups.last().expect("an answer").id;
        let place = state.popup_asked(first).expect("which remembers its question");
        let doc = state.views[&first].doc;
        let at = state.docs[doc].text.to_string().find("SignalChanged").unwrap();

        // The word in it, chased.
        state.apply(
            Action::LspQuery { view: first, kind: Ask::Hover, at: Some(at + 3), auto: true },
            &w,
        );
        let (request, chase) = chasing(&state, Ask::Definition);
        assert_eq!(chase.word, "SignalChanged");
        assert_eq!(state.asks[&request].asked.as_ref(), Some(&place));

        let declared = crate::testing::temp_root().join("does-not-need-to-exist-either.rs");
        state.apply(
            Action::LspReply {
                request,
                reply: LspReply::Locations(vec![crate::workers::lsp::Loc {
                    path: declared.clone(),
                    line: 41,
                    character: 3,
                }]),
            },
            &w,
        );
        let read = *state.chases.keys().next().expect("the file is being read");
        state.apply(
            Action::WordLocated { request: read, path: declared, at: Some((43, 9)) },
            &w,
        );
        let request = *state
            .asks
            .iter()
            .find(|(_, ask)| ask.kind == Ask::Hover)
            .map(|(id, _)| id)
            .expect("a hover where the word is written");

        let answer = "```rust\ntype SignalChanged = bool\n```";
        state.apply(
            Action::LspReply { request, reply: LspReply::Hover(answer.into()) },
            &w,
        );
        assert_eq!(state.win().popups.len(), 2, "the second answer is a second popup");
        let second = state.win().popups.last().expect("the second").id;
        assert_eq!(state.win().popups[1].origin, first);
        assert!(state.popup_asked(second).is_some(), "and it remembers where it was asked");
    }

    /// Only a server's own answer is chased. The composed popups this editor
    /// writes itself — a scope name, a report — have no declaration behind a
    /// word in them, and a chase from one would be a question about nothing.
    #[test]
    fn a_word_this_editor_wrote_is_not_chased() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.docs.insert(Document::composed(
            "scope".into(),
            Rope::from_str("source.rust meta.function.rust\n"),
            Language::Markdown,
            Vec::new(),
        ));
        let view = state.new_view(doc);
        let opening = Opening {
            overloads: None,
            origin: tab,
            anchor: 3,
            kind: PopupKind::Info,
            transient: true,
            asked: None,
        };
        state.open_popup(view, opening, &w);
        let popup = state.win().popups[0].id;
        state.apply(
            Action::LspQuery { view: popup, kind: Ask::Hover, at: Some(3), auto: true },
            &w,
        );
        assert!(state.asks.is_empty(), "nothing to chase, so nothing was asked");
        assert!(state.chases.is_empty());
    }

    /// Lazy, never stale: an answer about text that has been edited since is
    /// dropped rather than shown against text it does not describe.
    #[test]
    fn a_reply_about_an_edited_document_is_dropped() {
        let (mut state, w, tab) = with_a_file();
        let request = ask(&mut state, tab, Ask::Hover);
        state.apply(
            Action::Edit {
                tab,
                op: EditOp::Insert("x".into()),
            },
            &w,
        );
        state.apply(
            Action::LspReply {
                request,
                reply: LspReply::Hover("stale".into()),
            },
            &w,
        );
        assert!(state.win().popups.is_empty());
        // And the request is not left waiting forever either.
        assert!(state.asks.is_empty());
    }

    /// Popups chain, and a chain is replaced from the point it forks: asking
    /// again from the same view takes down what the old answer opened, and the
    /// documents behind them go with it.
    #[test]
    fn asking_again_replaces_the_chain_below() {
        let (mut state, w, tab) = with_a_file();
        let docs_before = state.docs.len();

        let first = ask(&mut state, tab, Ask::Hover);
        state.apply(
            Action::LspReply {
                request: first,
                reply: LspReply::Hover("one".into()),
            },
            &w,
        );
        let inner_origin = state.win().popups[0].id;
        // A hover asked from inside the popup: the chain grows.
        let nested = ask(&mut state, inner_origin, Ask::Hover);
        state.apply(
            Action::LspReply {
                request: nested,
                reply: LspReply::Hover("two".into()),
            },
            &w,
        );
        assert_eq!(state.win().popups.len(), 2);
        assert_eq!(state.docs.len(), docs_before + 2);

        // Asking the tab again replaces both.
        let again = ask(&mut state, tab, Ask::Hover);
        state.apply(
            Action::LspReply {
                request: again,
                reply: LspReply::Hover("three".into()),
            },
            &w,
        );
        assert_eq!(state.win().popups.len(), 1);
        assert_eq!(state.docs.len(), docs_before + 1);
        assert_eq!(state.views.len(), 2);

        // Closing it leaves nothing behind.
        state.apply(Action::CloseAllPopups, &w);
        assert!(state.win().popups.is_empty());
        assert_eq!(state.docs.len(), docs_before);
        assert_eq!(state.views.len(), 1);
        assert_eq!(state.focus(), Some(tab));
    }

    /// One render pass, with a popup up.
    ///
    /// There is no window here — egui runs perfectly well against a `RawInput`
    /// — so this is the whole UI pass: the menu bar, the tab bar, the editor,
    /// and the popup drawn over it through the editor's own code. It is the
    /// test that a popup is really just a view: if it were not, laying one out
    /// inside the editor that owns it is where that would fall apart.
    /// What an editor with nothing happening in it asks the frame loop for.
    ///
    /// This is the whole of idle cost: eframe sleeps until the shortest delay
    /// the frame asked for, so a frame that asks for zero is an editor pinned
    /// at the refresh rate for as long as it is open. It has been one: the
    /// caret's fade asked for its next step 16 ms out, egui subtracts its
    /// predicted frame time from every deadline, and 16 ms became "now".
    ///
    /// A real file, drawn at a window's size, through the whole UI — the
    /// cheapest way to ask the question is to run a frame and read the answer.
    #[test]
    fn an_idle_frame_lets_the_editor_sleep() {
        let (workers, _rx) = Workers::new();
        let mut state = AppState::default();
        let text = std::fs::read_to_string("src/tabs/editor.rs").unwrap();
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/tmp/idle.rs")),
            Rope::from_str(&text),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::ViewportRows { tab, rows: 40, tail: 0.0, cols: 80 }, &workers);

        let frame = |state: &mut AppState, ctx: &egui::Context, time: f64, focused: bool| {
            let mut viewports = egui::ViewportIdMap::default();
            viewports.insert(
                egui::ViewportId::ROOT,
                egui::ViewportInfo { focused: Some(focused), ..Default::default() },
            );
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1400.0, 880.0),
                )),
                viewports,
                time: Some(time),
                ..Default::default()
            };
            let mut actions = Vec::new();
            let out = crate::testing::frame(ctx, raw, |ui| actions = crate::ui::render(state, ui));
            for action in actions {
                state.apply(action, &workers);
            }
            out.viewport_output[&egui::ViewportId::ROOT].repaint_delay
        };

        // A cycle of the caret's blink, each frame arriving when the one
        // before it asked to be woken. The first frames are a view learning
        // its size and asking for its colours; from then on nothing but the
        // caret is moving, and it is worth a couple of dozen frames a second
        // at its busiest — not the hundreds an immediate repaint would take.
        let ctx = egui::Context::default();
        let mut time = 0.0;
        let mut frames = 0;
        for _ in 0..4 {
            time += frame(&mut state, &ctx, time, true).as_secs_f64();
        }
        while time < 2.0 {
            let delay = frame(&mut state, &ctx, time, true);
            assert!(
                delay > std::time::Duration::ZERO,
                "an idle frame asked to be drawn again immediately: {:?}",
                ctx.repaint_causes()
            );
            time += delay.as_secs_f64();
            frames += 1;
        }
        assert!(frames < 60, "{frames} frames in two idle seconds");

        // And a window the keyboard is not in asks for nothing at all: there
        // is no caret to blink there, so the process sleeps until the user
        // comes back to it.
        let ctx = egui::Context::default();
        // Three to settle: egui styles a button from its response the frame
        // before, so a widget's first frame asks for one more to style it. On a
        // clock that runs, because what the screen asks a server waits a rest.
        for time in [9.0, 10.0, 11.0] {
            frame(&mut state, &ctx, time, false);
        }
        let delay = frame(&mut state, &ctx, 12.0, false);
        assert_eq!(
            delay,
            std::time::Duration::MAX,
            "an unfocused window kept painting: {:?}",
            ctx.repaint_causes()
        );
    }

    fn render_with(
        state: &AppState,
        events: Vec<egui::Event>,
    ) -> (Vec<Action>, egui::Context) {
        let ctx = egui::Context::default();
        let raw = egui::RawInput {
            // A window's worth of room, or everything lands in a 0×0 rect.
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 800.0),
            )),
            events,
            ..Default::default()
        };
        let mut actions = Vec::new();
        let _ = crate::testing::frame(&ctx, raw, |ui| {
            actions = crate::ui::render(state, ui);
        });
        (actions, ctx)
    }

    #[test]
    fn a_popup_draws_over_the_editor_and_escape_takes_it_down() {
        let (mut state, w, tab) = with_a_file();
        let request = ask(&mut state, tab, Ask::Hover);
        state.apply(
            Action::LspReply {
                request,
                reply: LspReply::Hover("```rust\nfn main()\n```\n\nthe entry point".into()),
            },
            &w,
        );
        assert_eq!(state.win().popups.len(), 1);

        // A frame with the popup up, and nothing else happening. It really is
        // on screen: the editor laid it out where the text it points at is.
        let (actions, ctx) = render_with(&state, Vec::new());
        // A view that has never been drawn does not know how many rows it
        // fits, text that has never been coloured has to ask for colours, and
        // a view seeing its caret for the first time starts following it.
        // Nothing else happens.
        assert!(
            actions.iter().all(|a| matches!(
                a,
                Action::ViewportRows { .. }
                    | Action::HighlightWindow { .. }
                    | Action::FollowCaret { .. }
            )),
            "an idle frame did something"
        );
        let area = ctx
            .memory(|m| m.area_rect(egui::Id::unique(("popup", state.win().popups[0].id))))
            .expect("the popup was not drawn");
        assert!(area.width() > 100.0 && area.height() > 20.0, "{area:?}");

        // Escape closes the popup rather than collapsing carets: both are bound
        // to it, and the popup is what is in front.
        let escape = vec![egui::Event::Key {
            key: egui::Key::Escape,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        }];
        let (actions, _) = render_with(&state, escape);
        assert!(
            actions
                .iter()
                .any(|a| matches!(a, Action::ClosePopup)),
            "escape with a popup up should close it"
        );
        for action in actions {
            state.apply(action, &w);
        }
        assert!(state.win().popups.is_empty());
    }

    /// Words that would not fit a row leave its end blank, and the box is drawn
    /// in to the rows there are: no wider than the widest, and no more of them.
    #[test]
    fn a_popup_is_as_wide_as_the_rows_it_wrapped_to() {
        let ctx = egui::Context::default();
        let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0)));
        let said = "Represents the completion of an asynchronous operation that somebody is waiting for";
        let mut drawn_in = 0;
        for width in (420..700).step_by(7) {
            let (mut state, w, tab) = with_a_file();
            state.metrics_mut().popup_width = Some(width as f32);
            let request = ask(&mut state, tab, Ask::Hover);
            state.apply(Action::LspReply { request, reply: LspReply::Hover(said.into()) }, &w);
            let popup = state.win().popups[0].id;
            for _ in 0..2 {
                let mut actions = Vec::new();
                let raw = egui::RawInput { screen_rect, ..Default::default() };
                let _ = crate::testing::frame(&ctx, raw, |ui| actions = crate::ui::render(&state, ui));
                for action in actions {
                    state.apply(action, &w);
                }
            }
            let area = ctx.memory(|m| m.area_rect(egui::Id::unique(("popup", popup)))).unwrap();
            drawn_in += usize::from(area.width() + 3.0 < width as f32);
            let view = &state.views[&popup];
            let doc = &state.docs[view.doc];
            let rows = |cols| crate::tabs::editor::wrap_ranges(doc, 4, cols, 0).len();
            assert!(rows(view.cols) <= view.rows, "{width}: a row is out of sight");
            let widest = crate::tabs::editor::widest_row(doc, 4, view.cols, 0);
            assert_eq!(rows(widest), rows(view.cols), "{width}: it breaks where it did");
        }
        assert!(drawn_in > 20, "only {drawn_in} were drawn in");
    }

    /// However narrow a popup was dragged, the last row of the answer is on
    /// screen or can be scrolled to.
    #[test]
    fn a_popup_of_any_width_shows_the_end_of_its_answer() {
        let mut cut = Vec::new();
        // One context for all of it: a new one loads the fonts again.
        let ctx = egui::Context::default();
        let screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0)));
        for paragraphs in [4, 14] {
            let (mut state, w, tab) = with_a_file();
            let answer: String = (0..paragraphs).map(|n| format!("{n} {}\n\n", "some words that wrap ".repeat(9))).collect();
            let request = ask(&mut state, tab, Ask::Hover);
            state.apply(Action::LspReply { request, reply: LspReply::Hover(answer) }, &w);
            let popup = state.win().popups[0].id;
            for width in (120..1000).step_by(7) {
                state.metrics_mut().popup_width = Some(width as f32);
                let settle = |state: &mut AppState| {
                    for _ in 0..2 {
                        let mut actions = Vec::new();
                        let raw = egui::RawInput { screen_rect, ..Default::default() };
                        let _ = crate::testing::frame(&ctx, raw, |ui| actions = crate::ui::render(state, ui));
                        for action in actions {
                            state.apply(action, &w);
                        }
                    }
                };
                settle(&mut state);
                state.apply(Action::Scroll { tab: popup, dx: 0.0, dy: 9_999.0 }, &w);
                settle(&mut state);
                let view = &state.views[&popup];
                let doc = &state.docs[view.doc];
                let top = view.scroll_y as usize;
                let below: usize = (top..doc.len_lines())
                    .map(|line| crate::tabs::editor::wrap_ranges(doc, state.tab_width(doc), view.cols, line).len())
                    .sum();
                let hidden = (below - view.scroll_row).saturating_sub(view.rows);
                if hidden > 0 {
                    cut.push((paragraphs, width, hidden));
                }
                state.apply(Action::Scroll { tab: popup, dx: 0.0, dy: -9_999.0 }, &w);
            }
        }
        assert!(cut.is_empty(), "paragraphs, width, rows out of reach: {cut:?}");
    }

    /// Wrapping the text moves the rows out from under the caret without
    /// touching the caret, and the frame that lays them out again is the only
    /// thing that can see it has gone off screen. This is the bug word wrap
    /// had: the follow counted *document* lines, so a view whose caret was
    /// twenty lines down thought it was showing it while wrapping had pushed
    /// it a hundred rows below the bottom edge.
    #[test]
    fn wrapping_the_text_brings_the_caret_back_onto_the_screen() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        // Lines far wider than the window, so each is many rows once wrapped.
        let text: String = (0..80)
            .map(|n| format!("{n} {}\n", "word ".repeat(60)))
            .collect();
        state.docs[doc].text = Rope::from_str(&text);
        let at = state.docs[doc].line_range(20).0;
        state.apply(Action::PlaceCursor { tab, pos: at, extend: false }, &w);

        // Drawn once unwrapped, with the caret comfortably on screen: the view
        // learns its height, and asks for no scroll.
        let settle = |state: &mut AppState| {
            let (actions, _) = render_with(state, Vec::new());
            let scrolled = actions
                .iter()
                .any(|a| matches!(a, Action::ScrollTo { .. }));
            for action in actions {
                state.apply(action, &w);
            }
            scrolled
        };
        settle(&mut state);
        assert!(!settle(&mut state), "an unwrapped view followed a caret it was already showing");
        assert!(state.views[&tab].follow_cursor, "a view showing its caret follows it");
        let before = state.views[&tab].scroll_y;

        // Wrap it. The caret's line is still twenty lines down and now a
        // hundred-odd rows down, so the view has to come with it.
        state.apply(Action::ToggleWordWrap, &w);
        assert!(settle(&mut state), "wrapping left the caret off screen");
        assert!(state.views[&tab].scroll_y > before);
        // And it settles: the caret is on screen, so the next frame asks for
        // nothing rather than the two ends of the window pulling at each other.
        assert!(!settle(&mut state), "the follow disagreed with itself");
    }

    /// Scrolling away from the caret is the one thing allowed to leave it off
    /// screen — a wheel notch means "show me somewhere else", and a view that
    /// snapped back would be a view that cannot be read. Scrolling back to it
    /// starts the following again.
    #[test]
    fn a_view_scrolled_off_its_caret_stays_where_it_was_put() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str(&"line\n".repeat(400));
        let settle = |state: &mut AppState| {
            let (actions, _) = render_with(state, Vec::new());
            let scrolled = actions
                .iter()
                .any(|a| matches!(a, Action::ScrollTo { .. }));
            for action in actions {
                state.apply(action, &w);
            }
            scrolled
        };
        settle(&mut state);
        assert!(state.views[&tab].follow_cursor);

        state.apply(Action::Scroll { tab, dx: 0.0, dy: 300.0 }, &w);
        assert!(!state.views[&tab].follow_cursor, "a wheel notch keeps following");
        assert!(!settle(&mut state), "the view was dragged back to the caret");
        assert_eq!(state.views[&tab].scroll_y, 300.0);

        // Back where the caret is: the view follows it again, and still does
        // not scroll — it is already showing it.
        state.apply(Action::Scroll { tab, dx: 0.0, dy: -300.0 }, &w);
        assert!(!settle(&mut state));
        assert!(state.views[&tab].follow_cursor, "the caret came back and was not picked up");
    }

    /// And sideways, which is the same thing on the other axis: dragging the
    /// horizontal bar away from the caret leaves it off screen across while its
    /// row is still perfectly on screen down. A re-arm that only asked about
    /// the row armed the follow on the very next frame and yanked the view
    /// straight back to the caret's column.
    #[test]
    fn a_view_scrolled_sideways_off_its_caret_stays_where_it_was_put() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str(&"word ".repeat(200).repeat(20));
        state.apply(Action::PlaceCursor { tab, pos: 20, extend: false }, &w);
        let settle = |state: &mut AppState| {
            let (actions, _) = render_with(state, Vec::new());
            let scrolled = actions
                .iter()
                .any(|a| matches!(a, Action::ScrollTo { .. }));
            for action in actions {
                state.apply(action, &w);
            }
            scrolled
        };
        settle(&mut state);
        assert!(state.views[&tab].follow_cursor);

        // What dragging the bar asks for.
        state.apply(Action::ScrollTo { tab, y: 0.0, x: 100.0, follow: false }, &w);
        assert!(!settle(&mut state), "the view was dragged back to the caret");
        assert_eq!(state.views[&tab].scroll_x, 100.0);
        assert!(!state.views[&tab].follow_cursor);

        // Back where the caret is: following again, and still no scroll.
        state.apply(Action::ScrollTo { tab, y: 0.0, x: 0.0, follow: false }, &w);
        assert!(!settle(&mut state));
        assert!(state.views[&tab].follow_cursor, "the caret came back and was not picked up");
    }

    /// The list of servers shows the exact argv of each, as shell, and running
    /// one is a separate step the user has to take.
    #[test]
    fn the_servers_there_are_come_with_the_commands_that_install_them() {
        let (mut state, w, tab) = with_a_file();
        state.apply(Action::OfferInstall { view: tab }, &w);

        // A tab, not a box over the text: the offer is about the file being
        // read, not about the word the caret happens to be on.
        assert!(state.win().popups.is_empty(), "an offer is a tab and a shelf");
        let view = state.win().tabs[state.win().active_tab.unwrap()].id;
        let shelf = state.shelves.get(&view).expect("no offer");
        assert_eq!(shelf.job(), Some(shelf::Job::Server(Language::Rust)));
        assert!(!shelf.busy, "nothing may run before it is asked for");
        let plan = shelf.plan().cloned().expect("rust-analyzer can be installed");
        assert_eq!(
            plan.steps[0].argv,
            ["rustup", "component", "add", "rust-analyzer"]
        );
        // And the way to run it is on the shelf, as a command like any other.
        assert!(shelf
            .buttons
            .iter()
            .any(|b| b.command == crate::keymap::command::Command::RunShelf));

        let doc = &state.docs[state.views[&view].doc];
        let text = doc.text.to_string();
        // Every candidate is named, and the command that would run is in the
        // document verbatim — what is on screen is what runs.
        assert!(text.contains("rust-analyzer"), "{text}");
        let install = format!("# Install language server for Rust\n\nInstalling rust-analyzer runs\n\n{}\n", plan.steps[0].argv.join(" "));
        assert!(text.contains(&install), "{text}");
        assert!(
            doc.segments.iter().any(|s| s.language == Language::Bash),
            "the command should read as shell"
        );

        // It draws, shelf and all, and nothing runs from drawing it.
        let (actions, _ctx) = render_with(&state, Vec::new());
        assert!(!actions.iter().any(|a| matches!(a, Action::RunShelf { .. })));
    }

    /// Find and replace is a shelf and a tab, not a panel: two boxes on the
    /// row, and the hits in the document under it, laid out the way Sublime
    /// Text lays them out — the file's path, then a line each.
    #[test]
    fn finding_text_asks_on_the_shelf_and_answers_in_the_tab() {
        use crate::keymap::command::Command;
        let (mut state, w, tab) = with_a_file();
        state.win_mut().tree.add_root(PathBuf::from("/p"), true);
        let tabs = state.win().tabs.len();

        state.apply(Action::StartSearch { scopes: Vec::new() }, &w);
        assert_eq!(state.win().tabs.len(), tabs + 1, "the answer is a tab of its own");
        let view = state.active_tab_id().unwrap();
        assert_ne!(view, tab);
        let shelf = state.shelves.get(&view).expect("no shelf");
        // Two boxes, and the caret starts in the question — never in the box
        // that rewrites files.
        assert!(shelf.field.as_ref().expect("nowhere to type").grab);
        assert!(!shelf.replace.as_ref().expect("nowhere to replace").grab);
        // Replace All is on the row, and it is last: the row goes up over
        // whatever somebody was reading, and it is the one button here that
        // changes files.
        assert_eq!(
            shelf.buttons.last().map(|b| b.command.clone()),
            Some(Command::ReplaceAll)
        );

        // Nothing is walked until the shelf is asked.
        state.apply(Action::SetShelfQuery { view, text: "needle".into() }, &w);
        state.apply(
            Action::SetShelfReplacement { view, text: "pin".into() },
            &w,
        );
        assert_eq!(state.shelves[&view].find().unwrap().generation, 0);

        state.apply(Action::RunShelf { view }, &w);
        let find = state.shelves[&view].find().unwrap();
        let generation = find.generation;
        assert!(find.roots.is_empty(), "the folders on show, resolved again at each ask");
        assert!(state.shelves[&view].busy);
        let doc = state.views[&view].doc;
        assert_eq!(state.docs[doc].linked.as_ref().unwrap().asked.roots, [PathBuf::from("/p")]);
        assert_eq!(state.docs[doc].label.as_deref(), Some("Find: needle"));
        assert_eq!(state.docs[doc].text.to_string(), "0 matches in 0 files\n");

        let hits = found::FileHits {
            path: PathBuf::from("/p/src/main.rs"),
            lines: vec![found::Line { line: 41, text: "    let needle = 1;".into(), col: Some(8) }],
            matches: 1,
        };
        state.apply(
            Action::SearchResults { generation, files: vec![hits.clone()], left_out: Default::default(), done: true },
            &w,
        );
        assert_eq!(
            state.docs[doc].text.to_string(),
            "1 match in 1 file\n\n/p/src/main.rs:\n    let needle = 1;"
        );
        assert!(!state.docs[doc].is_dirty(), "what the walk wrote is not an edit");
        assert!(!state.shelves[&view].busy);
        assert_eq!(state.win().status, "1 match in 1 file");
        // The line under the caret opens its file there.
        state.views.get_mut(&view).unwrap().set_carets(vec![Caret::at(
            state.docs[doc].text.line_to_char(3) + 8,
        )]);
        state.apply(Action::OpenUnderCursors(view), &w);
        assert_eq!(
            state.pending_goto,
            [(PathBuf::from("/p/src/main.rs"), 41, 8, false)]
        );

        // An answer to a question that has been retyped since is dropped, not
        // appended under the new one.
        state.apply(Action::SelectTab(tabs), &w);
        state.apply(Action::SetShelfQuery { view, text: "thread".into() }, &w);
        state.apply(Action::RunShelf { view }, &w);
        state.apply(
            Action::SearchResults { generation, files: vec![hits], left_out: Default::default(), done: true },
            &w,
        );
        assert_eq!(state.docs[doc].text.to_string(), "0 matches in 0 files\n");
        assert_eq!(state.shelves[&view].find().unwrap().found, 0);
        // What is typed to replace with survives the row being said again: it
        // is the answer to a question the search did not change.
        assert_eq!(state.shelves[&view].replacement(), "pin");

        // Stop moves the generation, so the walk stops at its next file and
        // what is already on its way back is dropped.
        let asked = state.shelves[&view].find().unwrap().asked.clone();
        state.apply(Action::StopShelf { view }, &w);
        assert!(!state.shelves[&view].busy);
        assert_eq!(
            asked.load(std::sync::atomic::Ordering::Relaxed),
            state.shelves[&view].find().unwrap().generation
        );

        // And the boxes are about the search on this row.
        assert!(!state.shelves[&view].find().unwrap().how.case);
        state.apply(Action::ToggleShelfCase { view }, &w);
        assert!(state.shelves[&view].find().unwrap().how.case);
        assert!(state.search_how.case, "and the next search comes up that way");
        state.apply(Action::ToggleWholeWord { view }, &w);
        assert!(state.shelves[&view].find().unwrap().how.whole_word);

        // A regex that will not compile is said on the row, and nothing walks.
        state.apply(Action::ToggleRegex { view }, &w);
        assert!(state.shelves[&view].find().unwrap().how.regex);
        let before = state.shelves[&view].find().unwrap().generation;
        state.apply(Action::SetShelfQuery { view, text: "(".into() }, &w);
        state.apply(Action::RunShelf { view }, &w);
        assert!(state.win().status.starts_with("not a regex"), "{}", state.win().status);
        assert_eq!(state.shelves[&view].find().unwrap().generation, before);
        state.apply(Action::ToggleRegex { view }, &w);
        state.apply(Action::SetShelfQuery { view, text: "thread".into() }, &w);

        // The chord again, on the tab already asking this, is the caret going
        // back into the field — not a second tab, and not a question that
        // forgot what was typed in it.
        let tabs = state.win().tabs.len();
        let generation = state.shelves[&view].find().unwrap().generation;
        state.apply(Action::StartSearch { scopes: Vec::new() }, &w);
        assert_eq!(state.win().tabs.len(), tabs);
        assert_eq!(state.active_tab_id(), Some(view));
        assert_eq!(state.shelves[&view].query(), "thread");
        assert_eq!(state.shelves[&view].replacement(), "pin");
        assert!(state.shelves[&view].field.as_ref().unwrap().grab);
        assert_eq!(state.shelves[&view].find().unwrap().generation, generation);

        // Somewhere else, it is a new question and a tab of its own — scoped to
        // what was picked, a file as much as a folder.
        state.apply(Action::SelectTab(0), &w);
        state.apply(
            Action::StartSearch { scopes: vec![PathBuf::from("/p/a.rs"), PathBuf::from("/p/src")] },
            &w,
        );
        assert_eq!(state.win().tabs.len(), tabs + 1);
        let other = state.active_tab_id().unwrap();
        assert_ne!(other, view);
        assert_eq!(
            state.shelves[&other].find().unwrap().roots,
            [PathBuf::from("/p/a.rs"), PathBuf::from("/p/src")]
        );
    }

    /// A tab of results, with one file open and one not, ready to be typed in.
    fn results_over(open_text: &str, closed_text: &str) -> (AppState, Workers, crossbeam_channel::Receiver<Action>, TabId, TabId, PathBuf, PathBuf) {
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let root = crate::testing::temp_path("te-linked");
        std::fs::create_dir_all(&root).unwrap();
        let open = root.join("open.rs");
        let closed = root.join("closed.rs");
        std::fs::write(&open, open_text).unwrap();
        std::fs::write(&closed, closed_text).unwrap();
        let opened = state.docs.insert(Document::new(Some(open.clone()), Rope::from_str(open_text)));
        state.open_doc_tab(opened);
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::StartSearch { scopes: vec![root.clone()] }, &w);
        let view = state.active_tab_id().unwrap();
        state.apply(Action::SetShelfQuery { view, text: "needle".into() }, &w);
        state.apply(Action::SetShelfReplacement { view, text: "pin".into() }, &w);
        state.run_find_in_files(view, &w);
        let generation = state.shelves[&view].find().unwrap().generation;
        let hits = |path: &PathBuf, text: &str| found::FileHits {
            path: path.clone(),
            lines: text
                .lines()
                .enumerate()
                .filter(|(_, line)| line.contains("needle"))
                .map(|(line, text)| found::Line { line, text: text.into(), col: Some(0) })
                .collect(),
            matches: 1,
        };
        state.apply(
            Action::SearchResults { generation, files: vec![hits(&open, open_text), hits(&closed, closed_text)], left_out: Default::default(), done: true },
            &w,
        );
        (state, w, rx, tab, view, open, closed)
    }

    fn type_at(state: &mut AppState, w: &Workers, view: TabId, at: usize, text: &str) {
        state.views.get_mut(&view).unwrap().set_carets(vec![Caret::at(at)]);
        state.apply(Action::Edit { tab: view, op: EditOp::Insert(text.into()) }, w);
    }

    /// The lines in a tab of results are the lines of their files: typed in
    /// either place, both say it, both tabs are dirty, and undo in the results
    /// never takes back what was typed in the file's own tab since.
    #[test]
    fn a_tab_of_results_edits_the_files_it_shows() {
        let (mut state, w, rx, tab, view, open, closed) =
            results_over("fn main() {\n    let needle = 1;\n}\n", "needle here\n");
        let results = state.views[&view].doc;
        let file = state.views[&tab].doc;
        let shown = |state: &AppState| state.docs[results].text.to_string();
        assert_eq!(
            shown(&state),
            format!(
                "2 matches in 2 files\n\n{}:\n    let needle = 1;\n\n{}:\nneedle here",
                open.display(),
                closed.display()
            )
        );
        assert!(!state.results_dirty(results));

        // Typed in the results: the file says it, and both tabs are dirty.
        let at = shown(&state).find("needle = 1").unwrap() + "needle".len();
        let at = state.docs[results].text.byte_to_char(at);
        type_at(&mut state, &w, view, at, "s");
        assert_eq!(state.docs[file].text.to_string(), "fn main() {\n    let needles = 1;\n}\n");
        assert!(shown(&state).contains("    let needles = 1;\n"));
        assert!(state.docs[file].is_dirty() && state.results_dirty(results));
        assert_eq!(state.views[&view].cursor(), at + 1, "the caret is past what it typed");

        // Typed in the file's own tab: the results say it.
        let at = state.docs[file].text.line_to_char(1);
        type_at(&mut state, &w, tab, at, "// ");
        assert!(shown(&state).contains("// "), "{}", shown(&state));

        // Undo here would take back an edit that is no longer the file's last.
        state.apply(Action::Undo { tab: view }, &w);
        assert!(state.docs[file].text.to_string().contains("// "));
        assert!(state.win().status.starts_with("changed since"), "{}", state.win().status);
        // Taken back in the file first, the step is still there to undo.
        state.apply(Action::Undo { tab }, &w);
        state.apply(Action::Undo { tab: view }, &w);
        assert_eq!(state.docs[file].text.to_string(), "fn main() {\n    let needle = 1;\n}\n");
        assert!(!state.docs[file].is_dirty() && !state.results_dirty(results));
        assert!(shown(&state).contains("    let needle = 1;\n"));

        // Typing at two carets, one of them on a header, types at the other.
        let header = state.docs[results].text.line_to_char(2);
        let line = state.docs[results].text.line_to_char(3);
        state.views.get_mut(&view).unwrap().set_carets(vec![Caret::at(header), Caret::at(line)]);
        state.apply(Action::Edit { tab: view, op: EditOp::Insert("x".into()) }, &w);
        assert_eq!(state.docs[file].text.to_string(), "fn main() {\nx    let needle = 1;\n}\n");
        assert_eq!(state.win().status, "carets outside the lines of files were left out");
        state.apply(Action::Undo { tab: view }, &w);
        assert_eq!(state.docs[file].text.to_string(), "fn main() {\n    let needle = 1;\n}\n");

        // A header is not a line of a file.
        let header = state.docs[results].text.line_to_char(2);
        let before = shown(&state);
        type_at(&mut state, &w, view, header, "x");
        assert_eq!(shown(&state), before);
        assert_eq!(state.win().status, "only the lines of files can be edited here");

        // A caret in a file that is not open opens it, in no tab.
        let tabs = state.win().tabs.len();
        let line = state.docs[results].text.len_lines() - 1;
        let pos = state.docs[results].text.line_to_char(line);
        state.apply(Action::PlaceCursor { tab: view, pos, extend: false }, &w);
        assert!(state.linking.contains(&closed), "the caret asked for the file");
        state.apply(Action::FileLoaded { path: closed.clone(), text: Rope::from_str("needle here\n"), disk: None }, &w);
        assert_eq!(state.win().tabs.len(), tabs, "no tab opened for it");
        let other = state.doc_by_path(&closed).unwrap();
        type_at(&mut state, &w, view, pos, "a ");
        assert_eq!(state.docs[other].text.to_string(), "a needle here\n");
        assert!(state.would_lose_work(view), "closing the results would lose it");
        // Quitting keeps it, as a tab of its own — once, however many views
        // of the results there are.
        state.apply(Action::CloneTab(state.win().tabs.iter().position(|t| t.id == view).unwrap()), &w);
        let session = state.window_session(state.win());
        let kept = session.tabs.iter().filter(|t| t.path.as_deref() == Some(closed.as_path())).count();
        assert_eq!(kept, 1);
        assert!(!state.would_lose_work(view), "the clone keeps it");
        // A second search showing it holds it too; still written once.
        state.apply(Action::SelectTab(0), &w);
        state.apply(Action::StartSearch { scopes: vec![closed.parent().unwrap().to_path_buf()] }, &w);
        let second = state.active_tab_id().unwrap();
        state.apply(Action::SetShelfQuery { view: second, text: "needle".into() }, &w);
        state.run_find_in_files(second, &w);
        let generation = state.shelves[&second].find().unwrap().generation;
        let hit = found::FileHits {
            path: closed.clone(),
            lines: vec![found::Line { line: 0, text: "a needle here".into(), col: Some(2) }],
            matches: 1,
        };
        state.apply(Action::SearchResults { generation, files: vec![hit], left_out: Default::default(), done: true }, &w);
        assert_ne!(second, view, "a second tab of results");
        let session = state.window_session(state.win());
        let kept = session.tabs.iter().filter(|t| t.path.as_deref() == Some(closed.as_path())).count();
        assert_eq!(kept, 1, "two tabs of results holding it write it once");

        // Saving the results saves the files changed through them.
        state.apply(Action::SelectTab(state.win().tabs.iter().position(|t| t.id == view).unwrap()), &w);
        state.apply(Action::Save { format: false }, &w);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while state.results_dirty(results) && std::time::Instant::now() < deadline {
            if let Ok(action) = rx.recv_timeout(std::time::Duration::from_millis(100)) {
                state.apply(action, &w);
            }
        }
        assert_eq!(std::fs::read_to_string(&closed).unwrap(), "a needle here\n");
        assert!(!state.results_dirty(results));
        assert!(!state.would_lose_work(view));
        let _ = crate::workers::delete::dir_all(open.parent().unwrap());
    }

    /// Edited in the results and in the file, undone in both, in any order:
    /// every line shown is the file's.
    #[test]
    fn results_say_what_the_file_says_whatever_is_edited() {
        let mut roll = crate::testing::dice(53);
        for round in 0..15 {
            let text: String = (0..12 + round).map(|n| if n % 3 == 0 || n % 7 == 1 { format!("needle {n}\n") } else { format!("line {n}\n") }).collect();
            let text = if round % 2 == 0 { text } else { text.trim_end().to_string() };
            let (mut state, w, _rx, tab, view, open, _) = results_over(&text, "needle c\n");
            let (results, file) = (state.views[&view].doc, state.views[&tab].doc);
            let mut did: Vec<String> = Vec::new();
            for _ in 0..60 {
                let at = if roll(3) == 0 { tab } else { view };
                let len = state.docs[state.views[&at].doc].len_chars();
                let carets = (0..1 + roll(3))
                    .map(|_| {
                        let from = roll(len + 1);
                        let to = if roll(3) > 0 { from } else { (from + roll(20)).min(len) };
                        Caret { anchor: from, ..Caret::at(to) }
                    })
                    .collect();
                state.views.get_mut(&at).unwrap().set_carets(carets);
                let op = match roll(14) {
                    0..=2 => EditOp::Insert("xy".into()),
                    3 => EditOp::Newline,
                    4 => EditOp::Paste("p\nq\n".into()),
                    5 | 6 => EditOp::Backspace,
                    7 => EditOp::Delete,
                    8 => EditOp::DeleteLines,
                    9 => EditOp::DuplicateLines,
                    10 => EditOp::MoveLines { down: roll(2) == 0 },
                    11 => EditOp::JoinLines,
                    12 => EditOp::DeleteWord { forward: roll(2) == 0 },
                    _ => EditOp::DeleteSelection,
                };
                let which = roll(6);
                did.push(format!("{} {which} {op:?} {:?}", at == view, state.views[&at].carets().iter().map(|c| c.range()).collect::<Vec<_>>()));
                match which {
                    0 => state.apply(Action::Undo { tab: at }, &w),
                    1 => state.apply(Action::Redo { tab: at }, &w),
                    _ => state.apply(Action::Edit { tab: at, op }, &w),
                }
                let (shown, said) = (&state.docs[results].text, &state.docs[file].text);
                let linked = state.docs[results].linked.as_deref().unwrap();
                for line in 0..shown.len_lines() {
                    let (start, end) = needle::content_range(shown, line);
                    let Some((doc, from)) = linked.to_source(start) else { continue };
                    assert_eq!(doc, file);
                    let (row, _) = needle::content_range(said, said.char_to_line(from));
                    assert_eq!(row, from, "round {round}: a line of {:?} is a line of the file: {did:#?}", shown.to_string());
                    let row = needle::row_text(said, said.char_to_line(from));
                    assert_eq!(shown.slice(start..end).to_string(), row, "round {round} line {line} of {:?}: {did:#?}", shown.to_string());
                }
                for view in [tab, view] {
                    let len = state.docs[state.views[&view].doc].len_chars();
                    assert!(state.views[&view].carets().iter().all(|c| c.range().1 <= len), "{did:#?}");
                }
            }
            let _ = crate::workers::delete::dir_all(open.parent().unwrap());
        }
    }

    /// The links survive what happens to files: a reload, a deletion of the
    /// lines shown, a paste of lines, a rename, a file deleted from disk.
    #[test]
    fn linked_results_follow_what_happens_to_their_files() {
        let (mut state, w, _rx, tab, view, open, closed) =
            results_over("one\nneedle a\nthree\nneedle b\nfive\n", "needle c\n");
        let results = state.views[&view].doc;
        let file = state.views[&tab].doc;
        let shown = |state: &AppState| state.docs[results].text.to_string();
        assert!(shown(&state).contains("needle a\n..\nneedle b"), "{}", shown(&state));

        // Rewritten on disk: a line above, and the first match changed.
        state.apply(
            Action::FileReloaded { path: open.clone(), text: Rope::from_str("zero\none\nneedle A\nthree\nneedle b\nfive\n"), disk: None, compared: None },
            &w,
        );
        assert!(
            shown(&state).contains(&format!("{}:\nneedle A\n..\nneedle b", open.display())),
            "lines added above do not pull the excerpt up: {}",
            shown(&state)
        );

        // The lines of an excerpt deleted in the file: it shows the line that
        // is there now, and nothing is torn.
        let line = state.docs[file].text.line_to_char(2);
        let end = state.docs[file].text.line_to_char(3);
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret { anchor: line, cursor: end, goal_col: None, primary: true }]);
        state.apply(Action::Edit { tab, op: EditOp::Backspace }, &w);
        assert!(shown(&state).contains(&format!("{}:\nthree\n..\nneedle b", open.display())), "{}", shown(&state));

        // Several lines pasted into the results land in the file, and the
        // block grows by them.
        let at = state.docs[results].text.to_string().find("needle b").unwrap();
        let at = state.docs[results].text.byte_to_char(at);
        state.views.get_mut(&view).unwrap().set_carets(vec![Caret::at(at)]);
        state.apply(Action::Edit { tab: view, op: EditOp::Paste("x\ny\n".into()) }, &w);
        assert!(state.docs[file].text.to_string().contains("x\ny\nneedle b"), "{}", state.docs[file].text);
        assert!(shown(&state).contains("x\ny\nneedle b\n"), "{}", shown(&state));
        let line = state.docs[results].text.char_to_line(at);
        let text_of = |id: DocId| state.docs.get(id).map(|d| d.text.clone());
        let linked = state.docs[results].linked.as_deref().unwrap();
        let place = linked.place(&state.docs[results].text, line + 2, text_of);
        assert_eq!(place, Some((open.clone(), state.docs[file].text.to_string().lines().position(|l| l == "needle b").unwrap())));

        // Renamed: the header follows, and the lines are still the file's.
        let renamed = open.with_file_name("renamed.rs");
        state.apply(Action::PathMoved { from: open.clone(), to: renamed.clone() }, &w);
        assert!(shown(&state).contains(&format!("{}:\nthree", renamed.display())), "{}", shown(&state));
        assert!(!shown(&state).contains(&format!("{}:", open.display())));
        let at = state.docs[results].text.to_string().find("three").unwrap();
        let at = state.docs[results].text.byte_to_char(at);
        type_at(&mut state, &w, view, at, "3");
        assert!(state.docs[file].text.to_string().contains("3three"));

        // The other file, opened for the results only and left clean, is
        // let go when it is deleted; its lines stay as they were.
        let pos = state.docs[results].text.to_string().find("needle c").unwrap();
        let pos = state.docs[results].text.byte_to_char(pos);
        state.apply(Action::PlaceCursor { tab: view, pos, extend: false }, &w);
        state.apply(Action::FileLoaded { path: closed.clone(), text: Rope::from_str("needle c\n"), disk: None }, &w);
        assert!(state.doc_by_path(&closed).is_some());
        state.apply(Action::PathsDeleted(vec![closed.clone()]), &w);
        assert!(state.doc_by_path(&closed).is_none(), "nothing holds a deleted file open");
        assert!(shown(&state).contains("needle c"));
        let _ = crate::workers::delete::dir_all(open.parent().unwrap());
    }

    /// Two tabs of results over one file: typing in one shows in the other,
    /// and closing one without saving lets go of what only it held.
    #[test]
    fn two_tabs_of_results_share_their_files() {
        let (mut state, w, _rx, _tab, view, _open, closed) = results_over("let needle = 1;\n", "needle c\n");
        let first = state.views[&view].doc;
        // From the file's tab: from the results it would ask that tab again.
        state.apply(Action::SelectTab(0), &w);
        state.apply(Action::StartSearch { scopes: vec![closed.parent().unwrap().to_path_buf()] }, &w);
        let other_view = state.active_tab_id().unwrap();
        state.apply(Action::SetShelfQuery { view: other_view, text: "needle".into() }, &w);
        state.run_find_in_files(other_view, &w);
        let generation = state.shelves[&other_view].find().unwrap().generation;
        let hit = found::FileHits {
            path: closed.clone(),
            lines: vec![found::Line { line: 0, text: "needle c".into(), col: Some(0) }],
            matches: 1,
        };
        state.apply(Action::SearchResults { generation, files: vec![hit], left_out: Default::default(), done: true }, &w);
        let second = state.views[&other_view].doc;
        // The first tab opens the file; the second links it as it lands.
        let pos = state.docs[first].text.to_string().find("needle c").unwrap();
        let pos = state.docs[first].text.byte_to_char(pos);
        state.apply(Action::SelectTab(state.win().tabs.iter().position(|t| t.id == view).unwrap()), &w);
        state.apply(Action::PlaceCursor { tab: view, pos, extend: false }, &w);
        state.apply(Action::FileLoaded { path: closed.clone(), text: Rope::from_str("needle c\n"), disk: None }, &w);
        type_at(&mut state, &w, view, pos, "!");
        assert!(state.docs[second].text.to_string().contains("!needle c"), "{}", state.docs[second].text);
        assert!(state.results_dirty(first) && state.results_dirty(second));
        // Either tab can be closed without losing it: the other holds it.
        assert!(!state.would_lose_work(view));
        let index = state.win().tabs.iter().position(|t| t.id == view).unwrap();
        state.apply(Action::CloseTab(index), &w);
        assert!(state.win().dialog.is_none(), "nothing to ask");
        let held = state.doc_by_path(&closed).expect("the other tab still holds it");
        assert!(state.docs[held].is_dirty());
        // The last one asks; Don't Save lets it go.
        assert!(state.would_lose_work(other_view));
        state.apply(Action::CloseView(other_view), &w);
        assert!(state.doc_by_path(&closed).is_none());
        let _ = crate::workers::delete::dir_all(closed.parent().unwrap());
    }

    /// A step of the results' undo whose files have all been closed since is
    /// passed over, and the one under it is undone.
    #[test]
    fn undo_in_results_passes_over_steps_in_closed_files() {
        let (mut state, w, _rx, tab, view, _open, closed) = results_over("needle\n", "a needle\n");
        let results = state.views[&view].doc;
        let file = state.views[&tab].doc;
        let at = |state: &AppState, what: &str| {
            let pos = state.docs[results].text.to_string().find(what).unwrap();
            state.docs[results].text.byte_to_char(pos)
        };
        let pos = at(&state, "needle\n");
        type_at(&mut state, &w, view, pos, "1");
        let pos = at(&state, "a needle");
        state.apply(Action::PlaceCursor { tab: view, pos, extend: false }, &w);
        state.apply(Action::FileLoaded { path: closed.clone(), text: Rope::from_str("a needle\n"), disk: None }, &w);
        type_at(&mut state, &w, view, pos, "2");
        let gone = state.doc_by_path(&closed).unwrap();
        state.docs[gone].history.mark_saved();
        state.apply(Action::PathsDeleted(vec![closed.clone()]), &w);
        assert!(state.doc_by_path(&closed).is_none());
        state.apply(Action::Undo { tab: view }, &w);
        assert_eq!(state.docs[file].text.to_string(), "needle\n");
        let _ = crate::workers::delete::dir_all(closed.parent().unwrap());
    }

    /// A window holding every view of a tab of results takes the files changed
    /// through it along when it closes, a clone of the tab beside it or not.
    #[test]
    fn closing_a_window_carries_the_results_and_their_unsaved_files() {
        let (mut state, w, _rx, _tab, view, _open, closed) = results_over("needle\n", "a needle\n");
        let first = state.win().id;
        let results = state.views[&view].doc;
        let pos = state.docs[results].text.to_string().find("a needle").unwrap();
        let pos = state.docs[results].text.byte_to_char(pos);
        state.apply(Action::PlaceCursor { tab: view, pos, extend: false }, &w);
        state.apply(Action::FileLoaded { path: closed.clone(), text: Rope::from_str("a needle\n"), disk: None }, &w);
        type_at(&mut state, &w, view, pos, "!");
        let file = state.doc_by_path(&closed).unwrap();
        assert!(state.docs[file].is_dirty());
        let index = state.win().tabs.iter().position(|t| t.id == view).unwrap();
        state.apply(Action::CloneTab(index), &w);
        state.apply(Action::NewWindow, &w);
        state.apply(Action::CloseWindow(first), &w);
        assert!(state.win_by(first).is_none());
        let file = state.doc_by_path(&closed).expect("the unsaved file is still open");
        assert!(state.docs[file].is_dirty());
        assert!(state.win().tabs.iter().any(|t| state.views.get(&t.id).is_some_and(|v| v.doc == results)));
        let _ = crate::workers::delete::dir_all(closed.parent().unwrap());
    }

    /// Typing through the results groups like typing anywhere, undoes from
    /// either side, keeps a file's own line endings, and grows an excerpt by
    /// the lines Enter makes at its end.
    #[test]
    fn typing_through_results_is_typing_in_the_file() {
        let (mut state, w, _rx, tab, view, _open, _closed) =
            results_over("a\r\nlet needle = 1;\r\nb\r\n", "x\n");
        let results = state.views[&view].doc;
        let file = state.views[&tab].doc;
        let shown = |state: &AppState| state.docs[results].text.to_string();
        let end = shown(&state).find("= 1;").unwrap() + "= 1;".len();
        let end = state.docs[results].text.byte_to_char(end);

        // A word typed is one step, in the file's history and in the tab's.
        state.views.get_mut(&view).unwrap().set_carets(vec![Caret::at(end)]);
        for c in ["/", "/", " ", "x"] {
            state.apply(Action::Edit { tab: view, op: EditOp::Insert(c.into()) }, &w);
        }
        assert_eq!(state.docs[file].text.to_string(), "a\r\nlet needle = 1;// x\r\nb\r\n");
        assert_eq!(state.docs[results].linked.as_ref().unwrap().undo.len(), 1, "{:?}", state.docs[results].linked.as_ref().unwrap().undo);

        // Enter at the end of the excerpt: the line is the file's, with the
        // file's ending, and the excerpt grows by it.
        state.apply(Action::Edit { tab: view, op: EditOp::Newline }, &w);
        state.apply(Action::Edit { tab: view, op: EditOp::Insert("z".into()) }, &w);
        assert_eq!(state.docs[file].text.to_string(), "a\r\nlet needle = 1;// x\r\nz\r\nb\r\n");
        assert!(shown(&state).ends_with("let needle = 1;// x\r\nz"), "{:?}", shown(&state));
        // The caret is after the z, where it was typed.
        let caret = state.views[&view].cursor();
        assert_eq!(state.docs[results].text.char(caret - 1), 'z');

        // Backspace at the start of a block would eat the header's line break.
        let start = state.docs[results].text.line_to_char(3);
        let before = shown(&state);
        state.views.get_mut(&view).unwrap().set_carets(vec![Caret::at(start)]);
        state.apply(Action::Edit { tab: view, op: EditOp::Backspace }, &w);
        assert_eq!(shown(&state), before);

        // Undone in the file's own tab, what the results typed goes there too.
        while !state.docs[file].history.steps().is_empty() {
            state.apply(Action::Undo { tab }, &w);
        }
        assert_eq!(state.docs[file].text.to_string(), "a\r\nlet needle = 1;\r\nb\r\n");
        assert!(shown(&state).ends_with("let needle = 1;"), "{:?}", shown(&state));
        // And the tab's own undo has nothing left that is still on top.
        state.apply(Action::Undo { tab: view }, &w);
        assert_eq!(state.docs[file].text.to_string(), "a\r\nlet needle = 1;\r\nb\r\n");
        let _ = crate::workers::delete::dir_all(_open.parent().unwrap());
    }

    /// One line break cannot be both of two files' endings: refused, and
    /// typing anything else at the same carets goes through.
    #[test]
    fn a_line_break_across_files_that_end_lines_differently_is_refused() {
        let (mut state, w, _rx, tab, view, open, closed) = results_over("let needle\r\n", "needle\n");
        let results = state.views[&view].doc;
        let file = state.views[&tab].doc;
        state.apply(Action::SelectTab(state.win().tabs.iter().position(|t| t.id == view).unwrap()), &w);
        let pos = state.docs[results].text.to_string().rfind("needle").unwrap();
        let pos = state.docs[results].text.byte_to_char(pos);
        state.apply(Action::PlaceCursor { tab: view, pos, extend: false }, &w);
        state.apply(Action::FileLoaded { path: closed.clone(), text: Rope::from_str("needle\n"), disk: None }, &w);
        let other = state.doc_by_path(&closed).unwrap();
        let first = state.docs[results].text.line_to_char(3);
        state.views.get_mut(&view).unwrap().set_carets(vec![Caret { primary: false, ..Caret::at(first) }, Caret::at(pos)]);
        let before = state.docs[results].text.to_string();
        state.apply(Action::Edit { tab: view, op: EditOp::Newline }, &w);
        assert_eq!(state.docs[results].text.to_string(), before);
        assert!(state.win().status.starts_with("these files end their lines differently"), "{}", state.win().status);
        state.apply(Action::Edit { tab: view, op: EditOp::Insert("#".into()) }, &w);
        assert_eq!(state.docs[file].text.to_string(), "#let needle\r\n");
        assert_eq!(state.docs[other].text.to_string(), "#needle\n");
        let _ = crate::workers::delete::dir_all(open.parent().unwrap());
    }

    /// Replace All opens what it has to, replaces in the files themselves,
    /// leaves them unsaved, and is one undo in the results.
    #[test]
    fn replace_all_in_results_is_one_undo() {
        let (mut state, w, _rx, _tab, view, open, closed) =
            results_over("let needle = 1;\n", "a needle\nb needle!\n");
        let results = state.views[&view].doc;
        let file = state.doc_by_path(&open).unwrap();
        state.apply(Action::ConfirmReplaceAll { view }, &w);
        assert!(state.linking.contains(&closed));
        assert_eq!(state.docs[file].text.to_string(), "let needle = 1;\n", "it waits for every file");
        state.apply(Action::FileLoaded { path: closed.clone(), text: Rope::from_str("a needle\nb needle!\n"), disk: None }, &w);
        let other = state.doc_by_path(&closed).unwrap();
        assert_eq!(state.docs[file].text.to_string(), "let pin = 1;\n");
        assert_eq!(state.docs[other].text.to_string(), "a pin\nb pin!\n");
        assert!(state.docs[results].text.to_string().contains("a pin\nb pin!"));
        assert!(state.results_dirty(results));
        state.apply(Action::Undo { tab: view }, &w);
        assert_eq!(state.docs[file].text.to_string(), "let needle = 1;\n");
        assert_eq!(state.docs[other].text.to_string(), "a needle\nb needle!\n");
        assert!(!state.results_dirty(results));

        // One caret on every line of both files: one keystroke, both files,
        // one undo.
        let text = state.docs[results].text.clone();
        let carets: Vec<Caret> = [3, 6, 7].iter().map(|&line| Caret { primary: false, ..Caret::at(text.line_to_char(line)) }).collect();
        state.views.get_mut(&view).unwrap().set_carets(carets);
        state.apply(Action::Edit { tab: view, op: EditOp::Insert("> ".into()) }, &w);
        assert_eq!(state.docs[file].text.to_string(), "> let needle = 1;\n");
        assert_eq!(state.docs[other].text.to_string(), "> a needle\n> b needle!\n");
        assert_eq!(state.views[&view].carets().len(), 3, "every caret survives");
        state.apply(Action::Undo { tab: view }, &w);
        assert_eq!(state.docs[other].text.to_string(), "a needle\nb needle!\n");
        assert_eq!(state.docs[file].text.to_string(), "let needle = 1;\n");
        let _ = crate::workers::delete::dir_all(open.parent().unwrap());
    }

    /// Find files named is a tab with the question on the row above it: one
    /// field, one mode in force, and a Search that is the same command the
    /// keyboard reaches.
    #[test]
    fn finding_files_named_asks_on_the_shelf_and_answers_in_the_tab() {
        use crate::keymap::command::Command;
        let (mut state, w, tab) = with_a_file();
        state.win_mut().tree.add_root(PathBuf::from("/p"), true);
        let tabs = state.win().tabs.len();

        state.apply(Action::FindFilesNamed { scopes: Vec::new() }, &w);
        assert_eq!(state.win().tabs.len(), tabs + 1, "the answer is a tab of its own");
        let view = state.active_tab_id().unwrap();
        assert_ne!(view, tab);
        let shelf = state.shelves.get(&view).expect("no shelf");
        let field = shelf.field.as_ref().expect("nowhere to type");
        assert!(field.text.is_empty());
        assert!(field.grab, "the caret belongs in the field the row goes up");
        assert_eq!(shelf.files().map(|f| f.mode), Some(shelf::Match::Plain));
        assert!(shelf.buttons.iter().any(|b| b.command == Command::RunShelf));
        // Which mode is in force is said by the row, not left to be guessed.
        assert_eq!(
            shelf
                .buttons
                .iter()
                .filter(|b| b.on)
                .map(|b| b.caption.as_str())
                .collect::<Vec<_>>(),
            ["Plain"]
        );
        // A list of paths is something people cut down, so it can be typed in.
        assert!(!state.docs[state.views[&view].doc].read_only);

        // The field is the one place the query lives, and nothing is walked
        // until the shelf is asked.
        state.apply(Action::SetShelfQuery { view, text: "shelf".into() }, &w);
        assert_eq!(state.shelves[&view].query(), "shelf");
        assert_eq!(state.shelves[&view].files().unwrap().generation, 0);

        state.apply(Action::RunShelf { view }, &w);
        let files = state.shelves[&view].files().unwrap();
        assert_eq!(files.generation, 1);
        assert!(files.roots.is_empty(), "the folders on show, resolved again at each ask");
        assert!(state.shelves[&view].busy, "a walk is out there");
        assert_eq!(
            state.docs[state.views[&view].doc].label.as_deref(),
            Some("Named: shelf")
        );
        // While one is running the offer is to call it off, not to start
        // another over the top of it.
        assert!(state.shelves[&view].buttons.iter().any(|b| b.command == Command::StopShelf));
        assert!(!state.shelves[&view].buttons.iter().any(|b| b.command == Command::RunShelf));

        // What comes back is one path a line, in full.
        state.apply(
            Action::FilesNamed {
                generation: 1,
                paths: vec!["/p/src/ui/shelf.rs".into(), "/p/src/state/shelf.rs".into()],
                done: true,
            },
            &w,
        );
        assert_eq!(
            state.docs[state.views[&view].doc].text.to_string(),
            "/p/src/ui/shelf.rs\n/p/src/state/shelf.rs"
        );
        assert!(!state.shelves[&view].busy);
        // An answer arriving is not work of the user's: the tab is typeable,
        // but nothing has been typed in it, so closing it asks nothing.
        assert!(!state.docs[state.views[&view].doc].is_dirty());
        // The count is a count, so it is said where counts are said — and the
        // row says where it is looking, in the words the user would use.
        assert_eq!(state.win().status, "2 files");
        // The row says where it is looking in the words the sidebar uses.
        assert_eq!(state.shelves[&view].message, "in p");

        // An answer to a question that has been retyped since is dropped, not
        // appended under the new one.
        state.apply(Action::SetShelfQuery { view, text: "state".into() }, &w);
        state.apply(Action::RunShelf { view }, &w);
        assert_eq!(state.docs[state.views[&view].doc].text.len_chars(), 0, "the old answer stayed");
        state.apply(
            Action::FilesNamed {
                generation: 1,
                paths: vec!["/p/src/ui/shelf.rs".into()],
                done: true,
            },
            &w,
        );
        assert_eq!(state.docs[state.views[&view].doc].text.len_chars(), 0);
        assert_eq!(state.shelves[&view].files().unwrap().found, 0);

        // The tab says what was asked, so a strip with two of these in it is
        // readable.
        assert_eq!(state.docs[state.views[&view].doc].label.as_deref(), Some("Named: state"));

        // Ticking the case box is a question about the query that is there, so
        // it is asked again rather than left disagreeing with the list.
        assert!(!state.shelves[&view].files().unwrap().case);
        state.apply(Action::ToggleShelfCase { view }, &w);
        assert!(state.shelves[&view].files().unwrap().case);
        assert_eq!(state.shelves[&view].files().unwrap().generation, 3, "it did not ask again");

        // Stop keeps what arrived and lets the walk go: the generation moves,
        // so what is still coming belongs to nobody.
        state.apply(
            Action::FilesNamed { generation: 3, paths: vec!["/p/a.rs".into()], done: false },
            &w,
        );
        state.apply(Action::StopShelf { view }, &w);
        assert!(!state.shelves[&view].busy);
        assert_eq!(state.docs[state.views[&view].doc].text.to_string(), "/p/a.rs");
        state.apply(
            Action::FilesNamed { generation: 3, paths: vec!["/p/b.rs".into()], done: true },
            &w,
        );
        assert_eq!(
            state.docs[state.views[&view].doc].text.to_string(),
            "/p/a.rs",
            "the walk that was called off went on writing"
        );
    }

    /// A search is a question, and asking a second one does not take the first
    /// answer down: two folders, two queries, two tabs, each with its own row
    /// and its own walk. How the last row was left is how the next comes up.
    #[test]
    fn a_second_search_is_a_second_tab() {
        let (mut state, w, _tab) = with_a_file();
        state.win_mut().tree.add_root(PathBuf::from("/p"), true);
        state.tree_mut().add_root(PathBuf::from("/p"), false);

        state.apply(Action::FindFilesNamed { scopes: vec![PathBuf::from("/p/src")] }, &w);
        let first = state.active_tab_id().unwrap();
        state.apply(Action::SetShelfQuery { view: first, text: "shelf".into() }, &w);
        state.apply(Action::ToggleShelfCase { view: first }, &w);
        state.apply(Action::SetShelfMode { view: first, mode: shelf::Match::Fuzzy }, &w);
        state.apply(Action::RunShelf { view: first }, &w);

        // Two rows in the sidebar are two places to look, and one question.
        // Which rows are folders is what the tree already said.
        state.tree_cache.listed(
            PathBuf::from("/p"),
            crate::state::filetree::DirListing {
                entries: ["assets", "md"]
                    .iter()
                    .map(|name| crate::state::filetree::FsEntry {
                        path: PathBuf::from("/p").join(name),
                        name: (*name).to_string(),
                        is_dir: true,
                        is_link: false,
                    })
                    .map(std::sync::Arc::new)
                    .collect(),
                ..Default::default()
            },
        );
        state.apply(
            Action::FindFilesNamed {
                scopes: vec![PathBuf::from("/p/assets"), PathBuf::from("/p/md")],
            },
            &w,
        );
        let second = state.active_tab_id().unwrap();
        assert_ne!(second, first, "the second search took the first one's tab");
        let files = state.shelves[&second].files().unwrap();
        assert_eq!(files.roots, [PathBuf::from("/p/assets"), PathBuf::from("/p/md")]);
        // How the row was last left is how it comes up.
        assert!(files.case, "the case box did not stick");
        assert_eq!(files.mode, shelf::Match::Fuzzy, "the mode did not stick");
        // Said relative to the sidebar root they are under, which is the half
        // of the path the user is not already looking at.
        assert_eq!(state.shelves[&second].message, "in assets, md");

        // Each answer goes to the tab that asked for it.
        state.apply(Action::SetShelfQuery { view: second, text: "json".into() }, &w);
        state.apply(Action::RunShelf { view: second }, &w);
        let (a, b) = (
            state.shelves[&first].files().unwrap().generation,
            state.shelves[&second].files().unwrap().generation,
        );
        assert_ne!(a, b);
        state.apply(
            Action::FilesNamed { generation: a, paths: vec!["/p/src/ui/shelf.rs".into()], done: true },
            &w,
        );
        state.apply(
            Action::FilesNamed { generation: b, paths: vec!["/p/assets/x.json".into()], done: true },
            &w,
        );
        assert_eq!(state.docs[state.views[&first].doc].text.to_string(), "/p/src/ui/shelf.rs");
        assert_eq!(state.docs[state.views[&second].doc].text.to_string(), "/p/assets/x.json");
    }

    /// Searching from the sidebar takes the keyboard out of the sidebar.
    ///
    /// A right-click on a folder opens the row with the caret in its field, and
    /// the tree going on holding the keyboard is what put the next letter into
    /// the tree's type-ahead instead of into the field — the search you were
    /// typing jumped rows in the sidebar behind it.
    #[test]
    fn searching_from_the_tree_hands_the_keyboard_to_the_row() {
        use crate::state::window::Pane;
        let (mut state, w, _tab) = with_a_file();
        state.win_mut().tree.add_root(PathBuf::from("/p"), true);
        state.settings_mut().sidebar_visible = true;
        state.apply(Action::FocusPane(Pane::Sidebar), &w);
        assert!(state.tree_has_keyboard());

        state.apply(Action::FindFilesNamed { scopes: Vec::new() }, &w);
        assert!(!state.tree_has_keyboard(), "the tree kept the keyboard");

        // And typing in the field keeps it there: the row is not the sidebar,
        // however the pointer got back to it.
        let view = state.active_tab_id().unwrap();
        state.apply(Action::FocusPane(Pane::Sidebar), &w);
        state.apply(Action::SetShelfQuery { view, text: "s".into() }, &w);
        assert!(!state.tree_has_keyboard());
    }

    /// A search is what was open, so it is what comes back: the row with the
    /// query in it, matched the way it was being matched, and the walk asked
    /// again. The list itself is not written down — it is about the disk, and
    /// the disk has had the time the editor was closed to change.
    #[test]
    fn a_search_comes_back_as_the_question_it_was_asking() {
        let (mut state, w, _tab) = with_a_file();
        state.win_mut().tree.add_root(PathBuf::from("/p"), true);
        state.apply(Action::FindFilesNamed { scopes: Vec::new() }, &w);
        let view = state.active_tab_id().unwrap();
        state.apply(Action::SetShelfQuery { view, text: "shelf".into() }, &w);
        state.apply(Action::SetShelfMode { view, mode: shelf::Match::Fuzzy }, &w);
        state.apply(Action::ToggleShelfCase { view }, &w);
        state.apply(
            Action::FilesNamed {
                generation: state.shelves[&view].files().unwrap().generation,
                paths: vec!["/p/src/ui/shelf.rs".into()],
                done: true,
            },
            &w,
        );

        let session = state.session();
        let written: Vec<&crate::user::session::TabSession> =
            session.tabs.iter().filter(|tab| tab.find.is_some()).collect();
        assert_eq!(written.len(), 1, "the search was not written down");
        let find = written[0].find.as_ref().unwrap();
        assert_eq!(find.query, "shelf");
        assert_eq!(find.mode, "fuzzy");
        assert!(find.case);
        // The answer is not kept — and neither is it kept as an untitled
        // buffer full of paths, which is what it used to come back as.
        assert!(written[0].text.is_none());
        assert!(written[0].path.is_none());

        let mut back = AppState::default();
        back.restore_session(session, &w);
        assert_eq!(back.win().tabs.len(), 1);
        let view = back.win().tabs[0].id;
        let shelf = back.shelves.get(&view).expect("the row did not come back");
        assert_eq!(shelf.query(), "shelf");
        let files = shelf.files().unwrap();
        assert_eq!(files.mode, shelf::Match::Fuzzy);
        assert!(files.case);
        // And it is asking again rather than showing what it found last week.
        assert!(shelf.busy, "the walk was not asked for again");
        assert_eq!(back.docs[back.views[&view].doc].text.len_chars(), 0);
        assert_eq!(
            back.docs[back.views[&view].doc].label.as_deref(),
            Some("Named: shelf")
        );
    }

    /// A pattern the engine will not take is answered where it was typed, on
    /// the key that asked — not by a walk that comes back with nothing and
    /// looks exactly like a query that matched no file.
    #[test]
    fn a_pattern_that_will_not_compile_is_refused_before_anything_is_walked() {
        let (mut state, w, _tab) = with_a_file();
        state.win_mut().tree.add_root(PathBuf::from("/p"), true);
        state.apply(Action::FindFilesNamed { scopes: Vec::new() }, &w);
        let view = state.active_tab_id().unwrap();
        state.apply(Action::SetShelfMode { view, mode: shelf::Match::Regex }, &w);
        state.apply(Action::SetShelfQuery { view, text: "(unclosed".into() }, &w);
        state.apply(Action::RunShelf { view }, &w);
        assert_eq!(state.shelves[&view].files().unwrap().generation, 0, "it walked anyway");
        assert!(!state.shelves[&view].busy);
        assert!(state.win().status.contains("not a regex"), "{}", state.win().status);
    }

    /// The shelf is the tab's, and it survives being left and come back to:
    /// it is keyed by the view, so switching tabs draws the other tab's answer
    /// (or none) and switching back finds this one exactly as it was.
    ///
    /// And it goes when the tab does — a row of controls about a tab nobody
    /// has any more is a row about nothing.
    #[test]
    fn a_shelf_belongs_to_its_tab_and_goes_with_it() {
        let (mut state, w, tab) = with_a_file();
        state.apply(Action::OfferInstall { view: tab }, &w);
        let offer = state.win().tabs[state.win().active_tab.unwrap()].id;
        assert_ne!(offer, tab, "the offer is a tab of its own");
        assert!(state.shelves.contains_key(&offer));
        assert!(!state.shelves.contains_key(&tab), "the file being read has nothing to offer");

        // Drawn over the tab it is about, and not over the other one.
        assert_eq!(crate::ui::shelf::of_active(&state), Some(offer));
        state.apply(Action::SelectTab(0), &w);
        assert_eq!(crate::ui::shelf::of_active(&state), None);
        state.apply(Action::SelectTab(1), &w);
        assert_eq!(crate::ui::shelf::of_active(&state), Some(offer));

        // Pressing what it offers runs the plan the tab is showing, once: the
        // shelf that offered it is replaced by the one that says it is running,
        // and that one has nothing to press — from the palette either, which
        // is the only other way in.
        state.apply(Action::RunShelf { view: offer }, &w);
        let shelf = state.shelves.get(&offer).expect("the shelf stayed");
        assert!(shelf.busy);
        assert!(shelf.buttons.is_empty(), "a running install offers nothing to run");
        assert!(state.running_jobs.contains(&shelf::Job::Server(Language::Rust)));
        // And asking again while it runs is the same install into the same
        // folder: the shelf is offering nothing, so nothing happens.
        state.apply(Action::RunShelf { view: offer }, &w);
        assert!(state.shelves.get(&offer).is_some_and(|s| s.busy));

        // The output has somewhere to land, and the failure leaves a retry.
        state.apply(
            Action::InstallFinished {
                job: shelf::Job::Server(Language::Rust),
                ok: false,
                stopped: false,
                detail: "no rustup".into(),
            },
            &w,
        );
        let shelf = state.shelves.get(&offer).expect("the shelf stayed");
        assert!(!shelf.busy);
        assert_eq!(shelf.buttons.len(), 1, "a failed install can be tried again");
        assert!(!state.running_jobs.contains(&shelf::Job::Server(Language::Rust)));

        // And it is the tab's: closing the tab takes it with it.
        state.apply(Action::CloseTab(1), &w);
        assert!(state.shelves.is_empty());
    }

    /// A server that is up is restarted for the one just installed, and keeps
    /// its files until it says they are lost: that is who hands them back.
    #[test]
    fn an_install_beside_a_running_server_leaves_its_files_to_the_restart() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs.get_mut(doc).expect("open").lsp_open = true;
        let key = (Language::Rust, state.docs[doc].lsp_root.clone());
        state.lsp.insert(key.clone(), LspStatus::Running("another".into()));
        state.apply(Action::OfferInstall { view: tab }, &w);
        assert!(state.docs.iter().any(|(_, d)| d.label.as_deref() == Some("Language servers for Rust")));
        state.apply(Action::InstallFinished { job: Job::Server(Language::Rust), ok: true, stopped: false, detail: String::new() }, &w);
        assert!(state.docs[doc].lsp_open, "withdrawn from a server that is going");
        assert!(state.lsp.contains_key(&key));
    }

    /// Output lands in the same document, and a successful install re-announces
    /// the open files — the point was to make it work now.
    #[test]
    fn install_output_streams_into_the_tab_and_success_retries_the_server() {
        let (mut state, w, tab) = with_a_file();
        state.apply(Action::OfferInstall { view: tab }, &w);
        let offer = state.win().tabs[state.win().active_tab.unwrap()].id;
        let doc = state.views[&offer].doc;

        state.apply(
            Action::InstallOutput {
                job: Job::Server(Language::Rust),
                line: "downloading…".into(),
            },
            &w,
        );
        assert!(state.docs[doc].text.to_string().contains("downloading…"));

        // The file was announced to a server that could not start — that is
        // what `lsp_open` records — and after a successful install it has to
        // be announced again, or nothing would ever reach the new server.
        state
            .docs
            .get_mut(state.views[&tab].doc)
            .unwrap()
            .lsp_open = true;
        state.apply(
            Action::InstallFinished {
                job: Job::Server(Language::Rust),
                ok: true,
                stopped: false,
                detail: String::new(),
            },
            &w,
        );
        // Behind the offer it is not on screen, so it waits to be looked at
        // rather than starting a server for a tab nobody is reading.
        assert!(!state.docs[state.views[&tab].doc].lsp_open);
        assert!(state.docs[doc].text.to_string().contains("starting the server"));
        assert!(!state.lsp.keys().any(|(language, _)| *language == Language::Rust));
        let back = state.win().tabs.iter().position(|t| t.id == tab).unwrap();
        state.apply(Action::SelectTab(back), &w);
        state.sync_showing(&w);
        assert!(
            state.docs[state.views[&tab].doc].lsp_open,
            "the document is open with the server again"
        );
    }

    /// A file behind another tab starts no server: it is announced the frame
    /// it comes on screen, which is what keeps a restored session of twenty
    /// tabs from starting a server for every language in it.
    #[test]
    fn a_hidden_file_is_announced_when_it_is_shown() {
        let (mut state, w, behind) = with_a_file();
        let hidden = state.views[&behind].doc;
        let front = state.docs.insert(Document::new(
            Some(crate::testing::temp_path("in-front.rs")),
            Rope::from_str("fn main() {}\n"),
        ));
        no_project(&mut state, front);
        state.open_doc_tab(front);
        state.announce_if_shown(hidden, &w);
        state.announce_if_shown(front, &w);
        assert!(!state.docs[hidden].lsp_open, "a tab nobody is looking at was announced");
        assert!(state.docs[front].lsp_open);

        let at = state.win().tabs.iter().position(|t| t.id == behind).unwrap();
        state.apply(Action::SelectTab(at), &w);
        state.sync_showing(&w);
        assert!(state.docs[hidden].lsp_open, "brought forward and still unannounced");
    }

    /// Diagnostics are an opinion about a version of the text, and the one
    /// about the text on screen wins however late it is — a publish for three
    /// keystrokes ago arriving second used to replace it, and paint marks in
    /// the columns the words used to be in.
    #[test]
    fn a_complaint_about_older_text_does_not_replace_one_about_this_text() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].lsp_open = true;
        let path = state.docs[doc].path.clone().unwrap();
        let complaint = |message: &str| document::Diagnostic {
            said: Default::default(),
            line: 0,
            start_u16: 0,
            end_line: 0,
            end_u16: 2,
            severity: document::Severity::Error,
            message: message.into(),
            source: None,
            unused: false,
            deprecated: false,
            related: Vec::new(),
            page: None,
        };

        state.apply(
            Action::Diagnostics { by: server(&state, doc), path: path.clone(), version: Some(5), said: Default::default(), items: vec![complaint("now")] },
            &w,
        );
        state.apply(
            Action::Diagnostics { by: server(&state, doc), path: path.clone(), version: Some(3), said: Default::default(), items: vec![complaint("then")] },
            &w,
        );
        let items = state.docs[doc].diagnostics.get().expect("something was said");
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].message, "now", "the older answer lost the race");

        // The newer one still lands, and a server that names no version at all
        // is taken at its word, as it always has been.
        state.apply(
            Action::Diagnostics { by: server(&state, doc), path: path.clone(), version: Some(6), said: Default::default(), items: vec![complaint("later")] },
            &w,
        );
        assert_eq!(state.docs[doc].diagnostics.get().unwrap()[0].message, "later");
    }

    /// The pointer moves along a line of code and each word supersedes the one
    /// before it. Only the newest question is still worth an answer — the
    /// others are called off rather than left running, because a server asked
    /// forty questions nobody will read answers all forty.
    #[test]
    fn a_question_asked_again_replaces_the_one_before_it() {
        let (mut state, w, tab) = with_a_file();
        for at in 0..6 {
            state.apply(
                Action::LspQuery { view: tab, kind: Ask::Hover, at: Some(at), auto: true },
                &w,
            );
        }
        assert_eq!(state.asks.len(), 1, "one question outstanding, not six");

        // A different question about the same view is a different question:
        // asking where something is defined does not call off asking what it
        // is.
        state.apply(
            Action::LspQuery { view: tab, kind: Ask::Definition, at: Some(3), auto: false },
            &w,
        );
        assert_eq!(state.asks.len(), 2);
    }

    /// What the server has been told is tracked by the numbers, not by a flag:
    /// a splice bumps the version and records a change, so the two agree — and
    /// anything that replaced the rope instead leaves them disagreeing, which
    /// is what says the next message has to be the whole file.
    #[test]
    fn what_the_server_has_been_told_is_kept_by_the_numbers() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        announce(&mut state, doc, &w);
        assert_eq!(state.docs[doc].lsp_synced, state.docs[doc].version);

        state.docs[doc].apply_edit(&document::Edit {
            start: 0,
            removed: String::new(),
            inserted: "x".into(),
        });
        assert_eq!(state.docs[doc].lsp_changes.len(), 1);
        assert_eq!(
            state.docs[doc].lsp_synced + 1,
            state.docs[doc].version,
            "one splice, one version, one change to describe it"
        );

        state.notify_lsp_change(doc, &w);
        assert!(state.docs[doc].lsp_changes.is_empty(), "the changes went with the message");
        assert_eq!(state.docs[doc].lsp_synced, state.docs[doc].version);

        // A reload replaces the rope: the version moves and no change
        // describes it, which is the disagreement that means "send the file".
        state.docs[doc].text = Rope::from_str("everything else\n");
        state.docs[doc].version += 1;
        assert_ne!(
            state.docs[doc].lsp_synced + state.docs[doc].lsp_changes.len() as u64,
            state.docs[doc].version
        );
        state.notify_lsp_change(doc, &w);
        assert_eq!(state.docs[doc].lsp_synced, state.docs[doc].version);

        // And announcing it again is a clean slate at both ends.
        state.docs[doc].apply_edit(&document::Edit {
            start: 0,
            removed: String::new(),
            inserted: "y".into(),
        });
        state.docs[doc].lsp_open = false;
        announce(&mut state, doc, &w);
        assert!(state.docs[doc].lsp_changes.is_empty());
        assert_eq!(state.docs[doc].lsp_synced, state.docs[doc].version);
    }

    /// A squiggle says what it says in the popup, never in a tooltip beside
    /// it — including when there is no server to add anything to it, which is
    /// exactly when the tooltip used to be the only thing that appeared.
    #[test]
    fn a_squiggle_answers_in_the_popup_with_no_server_to_ask() {
        let (workers, _rx) = Workers::new();
        let mut state = AppState::default();
        // Plain text: nothing claims to have a language server for it, so the
        // query gets no further than the complaint.
        let path = crate::testing::temp_root().join("does-not-need-to-exist.txt");
        let doc = state.docs.insert(Document::new(
            Some(path),
            Rope::from_str("teh cat sat\n"),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        let version = state.docs[doc].version;
        state.docs[doc].accept_diagnostics(
            version,
            Default::default(),
            vec![document::Diagnostic {
                    said: Default::default(),
                    line: 0,
                    start_u16: 0,
                    end_u16: 3,
                    end_line: 0,
                    severity: document::Severity::Error,
                    message: "unknown word".into(),
                    source: Some("tester".into()),
                    unused: false,
                    deprecated: false,
                    related: Vec::new(),
                    page: None,
                }],
        );

        state.apply(
            Action::LspQuery { view: tab, kind: Ask::Hover, at: Some(1), auto: true },
            &workers,
        );
        let popup = state.win().popups.last().expect("the complaint opened no popup");
        assert!(matches!(popup.kind, PopupKind::Hover));
        let text = state.docs[state.views[&popup.id].doc].text.to_string();
        assert!(text.contains("unknown word"), "the popup says {text:?}");

        // A word with nothing said about it still has nothing to show.
        state.apply(Action::ClosePopupsOf { view: tab }, &workers);
        state.apply(
            Action::LspQuery { view: tab, kind: Ask::Hover, at: Some(9), auto: true },
            &workers,
        );
        assert!(state.win().popups.is_empty());
    }

    /// Asked out loud of a word in an answer, a question is about the word
    /// where that is declared, and about what the answer is of where it is not.
    #[test]
    fn a_word_pointed_at_in_an_answer_is_what_is_asked_about() {
        for found in [true, false] {
            let (mut state, w, _tab, popup, at) = with_an_answer("```rust\nfn main(el: DOMElement)\n```", "DOMElement");
            let own = state.popup_asked(popup).expect("the popup's own");
            state.apply(Action::LspQuery { view: popup, kind: Ask::References, at: Some(at + 3), auto: false }, &w);
            let (request, chase) = chasing(&state, Ask::Definition);
            assert_eq!(chase.word, "DOMElement");
            state.apply(Action::LspReply { request, reply: LspReply::Empty }, &w);
            let (request, _) = chasing(&state, Ask::Named);
            let there = crate::testing::temp_root().join("declares-it.rs");
            let loc = crate::workers::lsp::Loc { path: there.clone(), line: 41, character: 3 };
            let declared = crate::workers::lsp::Declared { name: "DOMElement".into(), kind: 5, container: String::new(), loc };
            state.apply(Action::LspReply { request, reply: LspReply::Named(if found { vec![declared] } else { Vec::new() }) }, &w);
            if found {
                let read = *state.chases.keys().next().expect("the file is being read");
                state.apply(Action::WordLocated { request: read, path: there.clone(), at: Some((41, 9)) }, &w);
            } else {
                let (request, _) = chasing(&state, Ask::Named);
                state.apply(Action::LspReply { request, reply: LspReply::Empty }, &w);
                if let Some(request) = state.asks.iter().find(|(_, ask)| ask.kind == Ask::Named).map(|(id, _)| *id) {
                    state.apply(Action::LspReply { request, reply: LspReply::Builtins(Vec::new()) }, &w);
                }
            }
            let asked = state.asks.values().find(|ask| ask.kind == Ask::References).expect("asked").asked.clone().unwrap();
            let place = (asked.path, asked.line, asked.character);
            assert_eq!(place, if found { (there, 41, 9) } else { (own.path, own.line, own.character) });
        }
    }

    /// An answer is text, not a file — and asking about a word in one used to
    /// be "no file: a language server has nothing to answer about". The words
    /// a server names in an answer carry where they were declared, and that is
    /// a place a server can be asked about in its turn.
    #[test]
    fn a_word_in_an_answer_is_asked_about_where_it_was_declared() {
        let (mut state, w, _tab) = with_a_file();
        let answer = state.docs.insert(Document::new(
            None,
            Rope::from_str("(method) String.replace(searchValue: string): string\n"),
        ));
        let at = state.docs[answer].text.to_string().find("searchValue").unwrap();
        state.docs[answer].links = vec![crate::syntax::Link {
            line: 0,
            start: at as u32,
            end: (at + "searchValue".len()) as u32,
            // Whole on Windows only with its drive, as a server there writes it.
            url: format!("file://{}/usr/lib/typescript/lib.es5.d.ts#L1234%2C33", if cfg!(windows) { "/C:" } else { "" }),
        }];
        state.open_doc_tab(answer);
        let view = state.active_tab_id().unwrap();

        // The linked word: a question, filed and waiting for an answer, once
        // the disk has said whose the file is.
        state.apply(
            Action::LspQuery { view, kind: Ask::Hover, at: Some(at + 3), auto: false },
            &w,
        );
        assert!(state.asks.is_empty());
        let linked = state.projects.keys().find(|(path, _)| path.ends_with("lib.es5.d.ts")).cloned().expect("looked for");
        state.apply(Action::ProjectFound { path: linked.0, language: linked.1, root: None }, &w);
        assert_eq!(state.asks.len(), 1, "the linked word was not asked about");
        assert!(!state.win().status.starts_with("no file"));

        // The prose around it links nowhere, so there is still nothing to ask
        // — and a pointer merely crossing it is not a question, so it says so
        // only when somebody actually asked.
        state.set_status("");
        state.apply(
            Action::LspQuery { view, kind: Ask::Hover, at: Some(1), auto: true },
            &w,
        );
        assert_eq!(state.asks.len(), 1);
        assert_eq!(state.win().status, "");
        state.apply(
            Action::LspQuery { view, kind: Ask::Hover, at: Some(1), auto: false },
            &w,
        );
        assert!(state.win().status.starts_with("no file"));
    }

    /// A minified bundle is never handed to a server, and asking about it says
    /// why; once it reads like code again, the next question announces it.
    #[test]
    fn a_generated_file_is_not_announced() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let bundle = "x".repeat(5_000);
        state.docs[doc].text = Rope::from_str(&bundle);
        announce(&mut state, doc, &w);
        assert!(!state.docs[doc].lsp_open);
        state.apply(Action::LspQuery { view: tab, kind: Ask::Hover, at: Some(1), auto: false }, &w);
        assert!(state.asks.is_empty());
        assert!(state.win().status.starts_with("a generated file"));

        state.docs[doc].text = Rope::from_str("fn main() {}\n");
        announce(&mut state, doc, &w);
        assert!(state.docs[doc].lsp_open);
    }

    /// A server that dies takes its idea of what is open with it, so the file
    /// has to be announced again — the crash used to leave the document marked
    /// as announced to a process that no longer existed, and every keystroke
    /// after it went nowhere.
    #[test]
    fn a_crashed_server_gets_the_open_files_announced_again() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        announce(&mut state, doc, &w);
        let language = state.docs[doc].language;
        let root = state.docs[doc].lsp_root.clone();
        assert!(state.docs[doc].lsp_open);

        state.apply(
            Action::LspServerLost { language, root: root.clone(), reopen: true },
            &w,
        );
        assert!(
            state.docs[doc].lsp_open,
            "the file is announced to the replacement"
        );

        // Dying faster than it starts: the file is left closed rather than fed
        // back to a server that cannot keep it, and the next query announces
        // it — one respawn per question asked, never a loop.
        state.apply(
            Action::LspServerLost { language, root, reopen: false },
            &w,
        );
        assert!(
            !state.docs[doc].lsp_open,
            "a server that keeps crashing is not handed the file again"
        );
    }

    /// A hand resting on a mouse is never still, and a tremor of a pixel is
    /// not a new question: it used to cross a character boundary, ask again,
    /// and get a second popup for the word already on screen — a flash, every
    /// frame, for as long as the pointer stayed put.
    #[test]
    fn a_resting_pointer_asks_once_however_much_the_hand_shakes() {
        let (workers, _rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(crate::testing::temp_root().join("does-not-need-to-exist.rs")),
            Rope::from_str("fn one() {}\nfn two() {}\nfn three() {}\nfn four() {}\n"),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        // The caret on one line, the pointer on another: they are different
        // questions, and the popup belongs to the pointer.
        state.apply(Action::GotoLine { tab, line: 2 }, &workers);

        // Where line 4's word is on screen: a popup anchored to it hangs just
        // under its row, which is geometry the editor computed rather than
        // geometry this test guessed.
        let anchor = state.docs[doc].line_range(3).0 + 4;
        let version = state.docs[doc].version;
        let request = state.file(PendingAsk { auto: true, ..PendingAsk::new(Ask::Hover, tab, anchor, doc, version) });
        state.apply(
            Action::LspReply {
                request,
                reply: LspReply::Hover("what it is".into()),
            },
            &workers,
        );
        let ctx = egui::Context::default();
        let frame = |state: &AppState, ctx: &egui::Context, time: f64, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 800.0),
                )),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut actions = Vec::new();
            let _ = crate::testing::frame(ctx, raw, |ui| actions = crate::ui::render(state, ui));
            actions
        };
        frame(&state, &ctx, 0.0, Vec::new());
        let area = ctx
            .memory(|m| m.area_rect(egui::Id::unique(("popup", state.win().popups[0].id))))
            .expect("the popup was not drawn");
        let point = egui::Pos2::new(area.left() + 4.0, area.top() - 8.0);
        state.apply(Action::CloseAllPopups, &workers);

        // The pointer arrives, and then shakes in place for a while.
        let mut asked = Vec::new();
        let mut time = 0.0;
        for step in 0..12 {
            time += 0.5;
            let jitter = if step % 2 == 0 { 1.0 } else { -1.0 };
            let events = vec![egui::Event::PointerMoved(
                point + egui::vec2(if step == 0 { 0.0 } else { jitter }, 0.0),
            )];
            for action in frame(&state, &ctx, time, events) {
                if let Action::LspQuery { at: Some(at), auto: true, .. } = &action {
                    asked.push(*at);
                }
                state.apply(action, &workers);
            }
        }
        assert_eq!(asked.len(), 1, "asked {asked:?} — one word, one question");
    }

    /// The caret comes to rest inside a name, and the server is asked where
    /// else that name is used — once, however many frames it stands there.
    #[test]
    fn a_caret_standing_in_a_name_asks_where_else_it_is_used() {
        let (_workers, _rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(crate::testing::temp_root().join("does-not-need-to-exist.rs")),
            Rope::from_str("fn total() {}\nfn other() { total() }\n"),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        state.views.get_mut(&tab).unwrap().set_cursor(5, false);
        let ctx = egui::Context::default();
        let frame = |state: &AppState, ctx: &egui::Context, time: f64| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 800.0),
                )),
                time: Some(time),
                ..Default::default()
            };
            let mut actions = Vec::new();
            let _ = crate::testing::frame(ctx, raw, |ui| actions = crate::ui::render(state, ui));
            actions
        };

        let mut asked = 0;
        let mut time = 1.0;
        for _ in 0..12 {
            time += 0.1;
            for action in frame(&state, &ctx, time) {
                if let Action::LspQuery { kind: Ask::Occurrences, .. } = &action {
                    asked += 1;
                }
            }
        }
        // Standing still is not asking again: the answer has not arrived, and
        // a question per frame would be sixty a second.
        assert_eq!(asked, 1, "one rest, one question");
    }

    /// What the answer does, and how it goes away. Nothing is drawn for a word
    /// the caret is no longer in, and nothing is drawn against text that has
    /// been edited since — both decided at the read, so neither survives the
    /// frame that changed it.
    #[test]
    fn underlines_last_exactly_as_long_as_the_caret_is_in_the_name() {
        let (workers, _rx) = Workers::new();
        let mut state = AppState::default();
        let text = "fn total() {}\nfn other() { total() }\n";
        let doc = state.docs.insert(Document::new(
            Some(crate::testing::temp_root().join("does-not-need-to-exist.rs")),
            Rope::from_str(text),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        let inside = text.find("total").unwrap() + 2;
        state.views.get_mut(&tab).unwrap().set_cursor(inside, false);

        let version = state.docs[doc].version;
        let request = state.file(PendingAsk { auto: true, ..PendingAsk::new(Ask::Occurrences, tab, inside, doc, version) });
        state.apply(
            Action::LspReply {
                request,
                reply: LspReply::Ranges(vec![
                    crate::workers::lsp::Span { line: 0, character: 3, end_line: 0, end_character: 8 },
                    crate::workers::lsp::Span { line: 1, character: 13, end_line: 1, end_character: 18 },
                ]),
            },
            &workers,
        );
        let found = state.caret_occurrences(tab).expect("both places are underlined");
        assert_eq!(found.ranges, vec![(3, 8), (27, 32)]);
        assert_eq!(&text[27..32], "total", "the second use, in offsets");

        // TypeScript names a whole template around the caret, lines and all.
        let request = state.file(PendingAsk { auto: true, ..PendingAsk::new(Ask::Occurrences, tab, inside, doc, version) });
        let spans = vec![
            crate::workers::lsp::Span { line: 0, character: 0, end_line: 1, end_character: 4 },
            crate::workers::lsp::Span { line: 0, character: 3, end_line: 0, end_character: 8 },
        ];
        state.apply(Action::LspReply { request, reply: LspReply::Ranges(spans) }, &workers);
        assert_eq!(state.caret_occurrences(tab).unwrap().ranges, vec![(3, 8)]);

        // Somewhere else in the line: the same buffer, a different name, and
        // there is nothing to draw until that one has been asked about.
        state.views.get_mut(&tab).unwrap().set_cursor(1, false);
        assert!(state.caret_occurrences(tab).is_none(), "a caret elsewhere underlines nothing");
        // Back in the name it was asked about, and the answer is still good:
        // nothing was thrown away, it simply stopped being drawn.
        state.views.get_mut(&tab).unwrap().set_cursor(inside, false);
        assert!(state.caret_occurrences(tab).is_some());

        // An edit moves the text the answer was about.
        state.apply(Action::Edit { tab, op: EditOp::Insert("x".into()) }, &workers);
        assert!(
            state.caret_occurrences(tab).is_none(),
            "an answer about the text before the edit is not drawn against the text after it"
        );
    }

    /// The pointer goes from one symbol to another in one movement and stops.
    /// The answer for the second one has to arrive without being asked twice:
    /// what makes a hover happen is the pointer being *still*, and a pointer
    /// that is still generates no events at all.
    #[test]
    fn a_pointer_that_jumps_to_another_symbol_and_stops_still_gets_an_answer() {
        let (workers, _rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(crate::testing::temp_root().join("does-not-need-to-exist.rs")),
            Rope::from_str("fn one() {}\nfn two() {}\nfn three() {}\nfn four() {}\n"),
        ));
        state.open_doc_tab(doc);
        no_project(&mut state, doc);
        let tab = state.active_tab_id().unwrap();
        let ctx = egui::Context::default();
        let frame = |state: &AppState, ctx: &egui::Context, time: f64, events: Vec<egui::Event>| {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(1200.0, 800.0),
                )),
                time: Some(time),
                events,
                ..Default::default()
            };
            let mut actions = Vec::new();
            let _ = crate::testing::frame(ctx, raw, |ui| actions = crate::ui::render(state, ui));
            actions
        };

        // Where a word is on screen, in the editor's own geometry rather than
        // this test's arithmetic: a popup anchored to it hangs just under its
        // row, so the row is just above the popup.
        let point_of = |state: &mut AppState, anchor: usize| {
            let version = state.docs[doc].version;
        let request = state.file(PendingAsk { auto: true, ..PendingAsk::new(Ask::Hover, tab, anchor, doc, version) });
            state.apply(
                Action::LspReply { request, reply: LspReply::Hover("what it is".into()) },
                &workers,
            );
            frame(state, &ctx, 0.0, Vec::new());
            let area = ctx
                .memory(|m| m.area_rect(egui::Id::unique(("popup", state.win().popups[0].id))))
                .expect("the popup was not drawn");
            state.apply(Action::CloseAllPopups, &workers);
            egui::Pos2::new(area.left() + 4.0, area.top() - 8.0)
        };
        // Two words, the second one *above* the first: nothing to do with a
        // popup covering anything, this is about the clock alone.
        let on_third = state.docs[doc].line_range(3).0 + 4;
        let on_first = state.docs[doc].line_range(1).0 + 4;
        let first = point_of(&mut state, on_third);
        let second = point_of(&mut state, on_first);

        // Rest on the first word until it is asked about, and answer it.
        let mut time = 1.0;
        let mut asked_at = None;
        for step in 0..8 {
            time += 0.2;
            let events = if step == 0 { vec![egui::Event::PointerMoved(first)] } else { Default::default() };
            for action in frame(&state, &ctx, time, events) {
                if let Action::LspQuery { at: Some(at), auto: true, .. } = &action {
                    asked_at = Some(*at);
                }
                state.apply(action, &workers);
            }
        }
        // The hover's own question, by name: the caret standing in a word asks
        // one of its own (`Ask::Occurrences`) from the same frames, and which
        // of the two a map hands over first is not a thing to depend on.
        let request = *state
            .asks
            .iter()
            .find(|(_, ask)| ask.kind == Ask::Hover)
            .map(|(id, _)| id)
            .expect("the first word was asked about");
        assert!(asked_at.is_some());
        state.apply(
            Action::LspReply { request, reply: LspReply::Hover("the first one".into()) },
            &workers,
        );
        assert_eq!(state.win().popups.len(), 1, "the first answer is on screen");

        // Now the pointer jumps to the other word in a single movement and
        // stops dead. Nothing else happens: no more events, and only the
        // frames the editor asked for.
        let mut asked = Vec::new();
        for step in 0..30 {
            time += 0.05;
            let events = if step == 0 { vec![egui::Event::PointerMoved(second)] } else { Default::default() };
            for action in frame(&state, &ctx, time, events) {
                if let Action::LspQuery { at: Some(at), auto: true, .. } = &action {
                    asked.push(*at);
                }
                state.apply(action, &workers);
            }
        }
        let (start, end) = state.docs[doc].line_range(1);
        assert!(
            asked.iter().any(|at| (start..end).contains(at)),
            "the second word was never asked about: {asked:?}"
        );
    }

    /// An answer about text that has changed since is dropped, so the pointer
    /// moving again within the word asks again. Lying still while somebody
    /// types, it asks nothing.
    #[test]
    fn an_edit_makes_a_word_worth_asking_about_again() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let end = state.docs[doc].len_chars();
        let word = "a_name_that_goes_on_for_a_good_while";
        state.docs.get_mut(doc).unwrap().text.insert(0, &format!("{word}\n").repeat(40));
        let ctx = egui::Context::default();
        let mut time = 0.0;
        let mut frames = |state: &mut AppState, x: f32| {
            let mut asked = 0;
            for _ in 0..8 {
                time += 0.2;
                let raw = egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 800.0))),
                    time: Some(time),
                    events: vec![egui::Event::PointerMoved(egui::pos2(x, 300.0))],
                    ..Default::default()
                };
                let mut actions = Vec::new();
                let _ = crate::testing::frame(&ctx, raw, |ui| actions = crate::ui::render(state, ui));
                for action in actions {
                    asked += usize::from(matches!(action, Action::LspQuery { kind: Ask::Hover, .. }));
                    state.apply(action, &w);
                }
            }
            asked
        };
        let x = (300..900).step_by(20).map(|x| x as f32).find(|x| frames(&mut state, *x) == 1).expect("over a word");
        assert_eq!(frames(&mut state, x + 6.0), 0, "the same word of the same text");
        state.views.get_mut(&tab).unwrap().set_cursor(state.docs[doc].len_chars() - end, false);
        for typed in ["x", "y"] {
            state.apply(Action::Edit { tab, op: EditOp::Insert(typed.into()) }, &w);
            assert_eq!(frames(&mut state, x + 6.0), 0, "it has not moved");
        }
        assert_eq!(frames(&mut state, x), 1, "and now it has");
    }

    /// A hover the pointer asked for stays out of the way: it never takes the
    /// keyboard, so typing goes on into the document underneath — and clicking
    /// it says you are reading it, which makes it an ordinary popup.
    #[test]
    fn a_hover_nobody_asked_for_does_not_take_the_keyboard() {
        let (mut state, w, tab) = with_a_file();
        let request = ask(&mut state, tab, Ask::Hover);
        if let Some(ask) = state.asks.get_mut(&request) {
            ask.auto = true;
        }
        state.apply(
            Action::LspReply {
                request,
                reply: LspReply::Hover("`fn main()`".into()),
            },
            &w,
        );
        let popup = state.win().popups[0].id;
        assert!(state.win().popups[0].transient);
        assert_eq!(state.focus(), Some(tab), "the tab still has the keyboard");
        assert!(state.is_transient(popup));

        // Typing lands in the document, not in the popup.
        state.apply(
            Action::Edit {
                tab: state.focus().unwrap(),
                op: EditOp::Insert("x".into()),
            },
            &w,
        );
        assert!(state.docs[state.views[&tab].doc].text.to_string().starts_with('x'));

        state.apply(Action::PinPopup { view: popup }, &w);
        assert_eq!(state.focus(), Some(popup));
        assert!(!state.is_transient(popup));
    }

    /// A question nobody asked out loud is never answered back; one that was
    /// gets an explanation.
    #[test]
    fn a_refused_question_is_answered_by_who_asked_it() {
        use Response::*;
        let rust = Refusal::NoServer(Language::Rust);
        // Nobody asked: the underlines, a typed letter, a bracket, a save.
        for why in [Refusal::NoFile, rust, Refusal::Generated, Refusal::NotInstalled, Refusal::Stopped] {
            assert_eq!(why.response(Ask::Occurrences, true, false), Clear);
            assert_eq!(why.response(Ask::Complete, true, false), Clear);
            assert_eq!(why.response(Ask::Signature, true, false), Clear);
            assert_eq!(why.response(Ask::Format, false, true), Clear);
            assert_eq!(why.response(Ask::Symbols, true, false), Clear);
        }
        // Asked by name, the list is a question like any other.
        assert_eq!(rust.response(Ask::Complete, false, false), Explain);
        assert_eq!(Refusal::NotInstalled.response(Ask::Hover, false, false), Explain);
        assert_eq!(Refusal::NotInstalled.response(Ask::Hover, true, false), Explain);
        assert_eq!(Refusal::NoFile.response(Ask::Definition, false, false), Redirect);
        assert_eq!(Refusal::Generated.response(Ask::Hover, false, false), Explain);
        assert_eq!(Refusal::Stopped.response(Ask::Hover, false, false), Explain);
    }

    /// A question the pointer asked fails quietly — a restart abandons every
    /// one in flight — while one asked by name says why.
    #[test]
    fn only_a_question_asked_out_loud_reports_its_failure() {
        let (mut state, w, tab) = with_a_file();
        for auto in [true, false] {
            state.set_status("");
            let request = ask(&mut state, tab, Ask::Definition);
            state.asks.get_mut(&request).unwrap().auto = auto;
            state.apply(Action::LspReply { request, reply: LspReply::Failed("the language server was stopped".into()) }, &w);
            assert_eq!(state.win().status.is_empty(), auto, "auto: {auto}");
        }
    }

    /// Over a file no server reads, the server's commands resolve to nothing:
    /// a menu has no rows for them, and the keys are left to whatever else.
    #[test]
    fn server_commands_resolve_only_where_a_server_could_answer() {
        use crate::keymap::{command::Target, Command};
        let (mut state, _w, _) = with_a_file();
        let commands = [
            Command::RestartLanguageServer,
            Command::ShowLanguageServerLog,
            Command::RenameSymbol,
            Command::Goto { kind: Ask::Definition },
        ];
        for command in &commands {
            assert!(command.to_action_for(&state, &Target::None).is_some(), "{command:?} in Rust");
        }
        let notes = state.docs.insert(Document::new(
            Some(crate::testing::temp_path("notes.txt")),
            Rope::from_str("words\n"),
        ));
        state.open_doc_tab(notes);
        for command in &commands {
            assert!(command.to_action_for(&state, &Target::None).is_none(), "{command:?} in plain text");
        }
    }

    /// A second question waits for the first to be answered rather than being
    /// answered no unseen.
    #[test]
    fn a_servers_second_question_waits_its_turn() {
        let (mut state, w, _) = with_a_file();
        for (server, message) in [("rust-analyzer", "first"), ("gopls", "second")] {
            state.apply(
                Action::LspQuestion { asked: ServerQuestion::about(server), message: message.into(), choices: Vec::new() },
                &w,
            );
        }
        assert_eq!(state.win().dialog.as_ref().map(|d| d.message.as_str()), Some("first"));
        state.apply(Action::AnswerDialog(0), &w);
        assert_eq!(state.win().dialog.as_ref().map(|d| d.message.as_str()), Some("second"));
        state.apply(Action::AnswerDialog(0), &w);
        assert!(state.win().dialog.is_none());
    }

    /// A window closed with a server's question up hands the question to a
    /// window that stays, rather than leaving the server unanswered.
    #[test]
    fn a_servers_question_outlives_the_window_it_was_asked_in() {
        let (mut state, w, _) = with_a_file();
        let second = state.open_window();
        state.window = second;
        state.apply(
            Action::LspQuestion { asked: ServerQuestion::about("gopls"), message: "Fetch?".into(), choices: vec!["Fetch".into()] },
            &w,
        );
        assert!(state.win().dialog.is_some());
        state.close_window(second, &w);
        let dialog = state.win().dialog.as_ref().expect("asked again in the window that stayed");
        assert_eq!(dialog.message, "Fetch?");
        let captions: Vec<&str> = dialog.buttons.iter().map(|b| b.caption.as_str()).collect();
        assert_eq!(captions, ["Fetch", "Dismiss"]);
    }

    /// What a process that has gone asked is taken back, whether it is up or
    /// still waiting, and the next one waiting goes up.
    #[test]
    fn a_dead_servers_questions_are_taken_back() {
        let (mut state, w, _) = with_a_file();
        for (pid, message) in [(7, "dead, up"), (7, "dead, waiting"), (8, "alive")] {
            state.apply(
                Action::LspQuestion { asked: ServerQuestion::of("gopls", pid), message: message.into(), choices: Vec::new() },
                &w,
            );
        }
        state.apply(Action::LspProcessEnded(7), &w);
        assert_eq!(state.win().dialog.as_ref().map(|d| d.message.as_str()), Some("alive"));
        assert!(state.server_questions.is_empty());
    }

    /// A project nobody is in any more takes its servers' states with it, so a
    /// folder opened again starts afresh; an open file keeps its project's.
    #[test]
    fn closing_a_project_forgets_its_servers_states() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let kept = state.served_root(&state.docs[doc]);
        let gone = Some(PathBuf::from("/nobody/is/here"));
        for root in [&kept, &gone] {
            state.apply(
                Action::LspStatusChanged { language: Language::Rust, root: root.clone(), status: LspStatus::Stopped },
                &w,
            );
        }
        state.sync_lsp_roots(&w);
        assert_eq!(state.lsp_status(Language::Rust, &kept), LspStatus::Stopped);
        assert_eq!(state.lsp_status(Language::Rust, &gone), LspStatus::NotConfigured);
    }

    /// A new file ends its lines as the settings say, one that has lines as it
    /// does, and Enter writes it.
    #[test]
    fn lines_end_in_a_new_file_as_the_settings_say() {
        use crate::state::document::LineEnding;
        let (mut state, w, _) = with_a_file();
        state.settings.new_line_ending = LineEnding::Crlf;
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::Edit { tab, op: EditOp::Paste("a\nb".into()) }, &w);
        assert_eq!(state.docs[state.views[&tab].doc].text.to_string(), "a\r\nb");
        state.open_new(crate::testing::temp_path("not-yet.txt"), &w);
        let made = state.views[&state.active_tab_id().unwrap()].doc;
        assert_eq!(state.docs[made].line_ending, LineEnding::Crlf);
        for (text, ending) in [("a\n", LineEnding::Lf), ("a", LineEnding::Crlf), ("", LineEnding::Crlf), ("a\rb", LineEnding::Cr)] {
            state.apply(Action::RestoreBuffer { path: None, text: text.into(), disk: None }, &w);
            let doc = state.views[&state.active_tab_id().unwrap()].doc;
            assert_eq!(state.docs[doc].line_ending, ending, "{text:?}");
        }
    }

    /// An install of a server shared by several languages is each of theirs:
    /// an offer from another of them waits on it instead of running it again.
    #[test]
    fn an_install_from_one_language_is_running_for_the_languages_it_shares() {
        let (mut state, _w, _) = with_a_file();
        state.running_jobs.insert(shelf::Job::Server(Language::JavaScript));
        assert!(state.installing(Language::TypeScript));
        assert!(!state.installing(Language::Rust));
        // One package, though each language has a server of its own in it.
        state.running_jobs.insert(shelf::Job::Server(Language::Json));
        assert!(state.installing(Language::Css) && state.installing(Language::Html));
        assert!(!state.installing(Language::Yaml), "another package");
        let plan = crate::workers::lsp::install_plans(Language::Json, &Default::default()).remove(0);
        for language in [Language::Json, Language::Css, Language::Html] {
            assert!(plan.languages().contains(&language), "{language:?}");
        }
    }

    /// Reading the log again refreshes the tab already showing it.
    #[test]
    fn a_servers_log_is_one_tab_however_often_it_is_read() {
        let (mut state, w, _) = with_a_file();
        let tabs = state.win().tabs.len();
        for log in ["the first, which is longer\n", "second\n"] {
            if let Some(view) = state.active_tab_id().filter(|_| state.win().tabs.len() > tabs) {
                state.views.get_mut(&view).unwrap().set_cursor(20, false);
            }
            state.apply(
                Action::LspLog { server: "rust-analyzer".into(), language: Language::Rust, root: None, log: Some(log.into()) },
                &w,
            );
        }
        assert_eq!(state.win().tabs.len(), tabs + 1);
        let view = state.active_tab_id().unwrap();
        assert_eq!(state.docs[state.views[&view].doc].text.to_string(), "second\n");
        assert_eq!(state.views[&view].cursor(), 0, "a caret is never past the end of the new one");
        // From the log itself, the server's commands mean that server.
        use crate::keymap::{command::Target, Command};
        assert!(matches!(
            Command::RestartLanguageServer.to_action_for(&state, &Target::None),
            Some(Action::LspServer { op: ServerOp::Restart, .. })
        ));
        assert_eq!(state.served(view), Some((Language::Rust, None)));
    }

    /// A server stopped by name stays stopped while its files are looked at,
    /// and a restart is what brings it back.
    #[test]
    fn a_stopped_server_stays_stopped_until_restarted() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let root = state.folder_for(state.docs[doc].path.as_deref().unwrap());
        state.apply(
            Action::LspStatusChanged { language: Language::Rust, root: root.clone(), status: LspStatus::Stopped },
            &w,
        );
        announce(&mut state, doc, &w);
        assert!(!state.docs[doc].lsp_open, "showing the file restarted the server");
        // And the status line, reading a file announced nowhere, says so.
        assert_eq!(state.doc_lsp_status(&state.docs[doc]), LspStatus::Stopped);
        state.apply(Action::LspQuery { view: tab, kind: Ask::Hover, at: None, auto: false }, &w);
        assert!(!state.docs[doc].lsp_open, "a question restarted the server");
        state.apply(Action::LspServer { view: tab, op: ServerOp::Restart }, &w);
        // What the worker answers a restart with, for every language the
        // server answers for, whether or not it had any files.
        state.apply(Action::LspServerLost { language: Language::Rust, root: root.clone(), reopen: true }, &w);
        assert_ne!(state.lsp_status(Language::Rust, &root), LspStatus::Stopped);
        assert!(state.docs[doc].lsp_open, "the restart announced the file");
    }

    /// A server's question is a dialog of its own answers, and the keyboard
    /// starts on Dismiss: Enter never agrees to what a server proposes.
    #[test]
    fn a_servers_question_starts_on_dismiss() {
        let (mut state, w, _) = with_a_file();
        state.apply(
            Action::LspQuestion {
                asked: ServerQuestion::about("rust-analyzer"),
                message: "Reload the workspace?".into(),
                choices: vec!["Reload".into(), "Not now".into()],
            },
            &w,
        );
        let dialog = state.win().dialog.as_ref().expect("asked");
        let captions: Vec<&str> = dialog.buttons.iter().map(|b| b.caption.as_str()).collect();
        assert_eq!(captions, ["Reload", "Not now", "Dismiss"]);
        assert_eq!((dialog.default, dialog.cancel), (2, 2));
        assert!(matches!(
            &dialog.buttons[0].action,
            Some(Action::LspAnswer { choice: Some(title), .. }) if title == "Reload"
        ));
        assert!(matches!(&dialog.buttons[2].action, Some(Action::LspAnswer { choice: None, .. })));
    }

    /// A language with several servers that can be installed offers each of
    /// them, the first picked; picking another is what Install then runs.
    #[test]
    fn an_install_offer_picks_among_the_servers_it_can_install() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(crate::testing::temp_path("offered.py")),
            Rope::from_str("x = 1\n"),
        ));
        state.docs[doc].language = Language::Python;
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        state.apply(Action::OfferInstall { view: tab }, &w);
        let view = state.win().tabs[state.win().active_tab.unwrap()].id;
        let plans = crate::workers::lsp::install_plans(Language::Python, &Default::default());
        assert!(plans.len() > 1, "python has more than one server to offer");
        let picks = |state: &AppState| -> Vec<(String, bool)> {
            state.shelves[&view]
                .buttons
                .iter()
                .filter(|b| matches!(b.command, Command::PickServer(_)))
                .map(|b| (b.caption.clone(), b.on))
                .collect()
        };
        let offered = picks(&state);
        assert_eq!(offered.len(), plans.len());
        assert_eq!(offered[0], (plans[0].command.clone(), true));
        // Each says what it needs, which is what the choice is between.
        let hints: Vec<Option<String>> = state.shelves[&view]
            .buttons
            .iter()
            .filter(|b| matches!(b.command, Command::PickServer(_)))
            .map(|b| b.hint.clone())
            .collect();
        assert!(hints.iter().zip(&plans).all(|(hint, plan)| hint.as_deref() == Some(plan.needs)));
        assert!(offered[1..].iter().all(|(_, on)| !on));
        // Every one of them is written out, so what runs is what was read.
        let text = state.docs[state.views[&view].doc].text.to_string();
        assert!(plans.iter().all(|plan| text.contains(&plan.steps[0].argv.join(" "))));

        state.apply(Action::PickServer { view, index: 1 }, &w);
        assert_eq!(state.shelves[&view].plan().map(|p| p.command.clone()), Some(plans[1].command.clone()));
        assert_eq!(picks(&state)[1], (plans[1].command.clone(), true));
    }

    /// Two projects run two servers of one kind, and one of them failing says
    /// nothing about the other: a file reads the status of its own.
    #[test]
    fn a_server_failing_in_one_project_leaves_the_other_running() {
        let (mut state, w, _) = with_a_file();
        let (one, two) = (Some(PathBuf::from("/one")), Some(PathBuf::from("/two")));
        let running = LspStatus::Running("rust-analyzer".into());
        let failed = LspStatus::Failed("out of memory".into());
        for (root, status) in [(&one, &running), (&two, &failed)] {
            state.apply(
                Action::LspStatusChanged { language: Language::Rust, root: root.clone(), status: status.clone() },
                &w,
            );
        }
        assert_eq!(state.lsp_status(Language::Rust, &one), running);
        assert_eq!(state.lsp_status(Language::Rust, &two), failed);
        assert_eq!(state.lsp_status(Language::Go, &one), LspStatus::NotConfigured);
    }

    /// A question to a server that is not installed installs nothing and opens
    /// nothing, whoever asked it: the install is asked for by its own name.
    #[test]
    fn a_question_never_installs_a_server() {
        let (mut state, w, tab) = with_a_file();
        let path = state.docs[state.views[&tab].doc].path.clone().unwrap();
        state.apply(
            Action::LspStatusChanged {
                language: Language::Rust,
                root: state.folder_for(&path),
                status: LspStatus::NotInstalled { tried: "rust-analyzer".into(), offer: Some("rust-analyzer".into()) },
            },
            &w,
        );
        state.apply(
            Action::LspQuery {
                view: tab,
                kind: Ask::Hover,
                at: Some(3),
                auto: true,
            },
            &w,
        );
        assert!(state.shelves.is_empty(), "nobody asked for an offer");
        // Asked out loud, it is told how.
        state.apply(
            Action::LspQuery {
                view: tab,
                kind: Ask::Hover,
                at: Some(3),
                auto: false,
            },
            &w,
        );
        assert!(state.shelves.is_empty() && state.running_jobs.is_empty());
        assert!(state.win().status.contains("Install Language Server"), "{}", state.win().status);
    }

    /// What was asked while there was no LanguageTool is asked again of the one
    /// just installed, and one that failed says why.
    #[test]
    fn a_languagetool_just_installed_is_asked_at_once() {
        let (mut state, w, _) = with_a_file();
        let doc = state.docs.keys().next().unwrap();
        let ended = |ok, stopped| Action::InstallFinished { job: Job::LanguageTool, ok, stopped, detail: "no network".into() };
        for (ok, stopped, said) in [(true, false, "installed"), (false, true, "stopped"), (false, false, "no network")] {
            state.running_jobs.insert(Job::LanguageTool);
            state.docs[doc].prose_sent = Some((0, 1, 0));
            state.apply(Action::InstallLanguageTool, &w);
            assert!(state.win().status.starts_with("already installing"));
            state.apply(ended(ok, stopped), &w);
            assert!(state.win().status.contains(said), "{}", state.win().status);
            assert!(state.running_jobs.is_empty());
            assert_eq!(state.docs[doc].prose_sent.is_none(), ok);
        }
    }

    /// The button on the status line installs with no tab; one that fails opens
    /// it, with why, what was printed and a way to try again.
    #[test]
    fn an_install_opens_a_tab_only_when_it_fails() {
        let (mut state, w, _) = with_a_file();
        let tabs = state.win().tabs.len();
        let job = Job::Server(Language::Rust);
        let ended = |ok, stopped| Action::InstallFinished { job, ok, stopped, detail: "npm is not installed".into() };
        // What `start_install` leaves, without running the command.
        let running = |state: &mut AppState| {
            let plan = crate::workers::lsp::install_plans(Language::Rust, &Default::default()).remove(0);
            state.running_jobs.insert(job);
            state.untabbed_installs.insert(Language::Rust, jobs::UntabbedInstall::new(plan));
            state.apply(Action::InstallOutput { job, line: "downloading…".into() }, &w);
        };
        for (ok, stopped) in [(true, false), (false, true)] {
            running(&mut state);
            // Pressed again, it is the same install.
            state.apply(Action::InstallServer { language: Language::Rust, offer: Some("rust-analyzer".into()) }, &w);
            assert!(state.win().status.starts_with("already installing"));
            state.apply(ended(ok, stopped), &w);
            assert_eq!(state.win().tabs.len(), tabs, "nothing to tell");
            assert!(state.untabbed_installs.is_empty() && !state.installing(Language::Rust));
        }
        running(&mut state);
        state.apply(ended(false, false), &w);
        assert_eq!(state.win().tabs.len(), tabs + 1);
        let view = state.active_tab_id().unwrap();
        let text = state.docs[state.views[&view].doc].text.to_string();
        assert!(text.contains("Installing rust-analyzer failed: npm is not installed"), "{text}");
        assert!(text.ends_with("downloading…"), "{text}");
        assert_eq!(state.shelves[&view].buttons.iter().map(|b| b.caption.as_str()).collect::<Vec<_>>(), ["Try Again"]);
    }

    /// Where no server can be installed from here, the tab says how to get one.
    #[test]
    fn a_server_that_cannot_be_installed_is_explained() {
        let (mut state, w, _) = with_a_file();
        state.apply(Action::InstallServer { language: Language::Lua, offer: None }, &w);
        let view = state.active_tab_id().unwrap();
        let text = state.docs[state.views[&view].doc].text.to_string();
        assert!(text.contains("- lua-language-server — "), "{text}");
        assert!(state.running_jobs.is_empty(), "nothing was offered, so nothing runs");
    }

    /// An outline lists the file's symbols, a row each, opens the one picked,
    /// and keeps its row on the symbol the caret is in.
    #[test]
    fn an_outline_lists_follows_and_opens() {
        let (mut state, w, tab) = with_a_file();
        let source = state.views[&tab].doc;
        state.apply(Action::ShowOutline(tab), &w);
        let outline = state.docs.iter().find(|(_, d)| d.outline.is_some()).map(|(id, _)| id).unwrap();
        let asking = |state: &AppState| state.asks.iter().find(|(_, ask)| ask.kind == Ask::Symbols).map(|(request, _)| *request);
        let request = asking(&state).expect("it asks");
        let symbol = |name: &str, line, end_line, depth| crate::workers::lsp::Symbol {
            name: name.into(),
            detail: String::new(),
            kind: 12,
            line,
            character: 0,
            end_line,
            end_character: 12,
            whole: crate::workers::lsp::Span { line, character: 0, end_line, end_character: 12 },
            depth,
        };
        state.apply(
            Action::LspReply { request, reply: LspReply::Symbols(vec![symbol("main", 0, 0, 0), symbol("inner", 0, 0, 1)]) },
            &w,
        );
        assert_eq!(state.docs[outline].text.to_string(), "fn main\n  fn inner\n");
        let found = state.docs[outline].link_at(12).map(|(_, _, target)| target);
        assert!(matches!(found, Some(crate::state::document::LinkTarget::Symbol(1))));

        // The source's caret is inside both; the innermost is the row.
        let view = state.views.keys().copied().find(|v| state.views[v].doc == outline).unwrap();
        state.win_mut().active_tab = state.tab_of_doc(source);
        state.views.get_mut(&tab).unwrap().set_cursor(4, false);
        state.sync_outlines(&w);
        assert_eq!(state.docs[outline].text.char_to_line(state.views[&view].cursor()), 1);

        // Typed into, the source is asked about again.
        state.apply(Action::Edit { tab, op: EditOp::Insert("x".into()) }, &w);
        state.sync_outlines(&w);
        let again = asking(&state).expect("it asks again");
        assert_ne!(again, request);
        state.apply(Action::LspNotOpened(state.docs[source].path.clone().unwrap()), &w);
        state.apply(Action::LspReply { request: again, reply: LspReply::Empty }, &w);
        state.sync_outlines(&w);
        assert_eq!(asking(&state), None, "once is enough of the same text");

        // A server that has read more of the project may say more of the file.
        state.apply(Action::LspDecorationsStale, &w);
        state.sync_outlines(&w);
        assert!(asking(&state).is_some());
    }

    /// An outline asked for before its file's project is known waits for it,
    /// and its answer is its rows and no palette.
    #[test]
    fn an_outline_waits_for_its_project() {
        let (mut state, w, tab) = with_a_file();
        let doc = &state.docs[state.views[&tab].doc];
        let (path, language) = (doc.path.clone().unwrap(), doc.language);
        state.projects.clear();
        state.apply(Action::ShowOutline(tab), &w);
        state.sync_outlines(&w);
        assert!(state.asks.is_empty() && state.unasked.len() == 1);
        let outline = state.docs.iter().find(|(_, d)| d.outline.is_some()).map(|(id, _)| id).unwrap();
        assert!(state.docs[outline].outline.as_ref().unwrap().listed.is_none(), "nothing is known of it yet");
        state.apply(Action::ProjectFound { path, language, root: None }, &w);
        let request = *state.asks.iter().find(|(_, ask)| ask.kind == Ask::Symbols).expect("it asks").0;
        let main = crate::workers::lsp::Symbol { name: "main".into(), detail: String::new(), kind: 12, line: 0, character: 0, end_line: 0, end_character: 12, whole: Default::default(), depth: 0 };
        state.apply(Action::LspReply { request, reply: LspReply::Symbols(vec![main]) }, &w);
        assert!(state.win().palette.is_none());
        assert_eq!(state.docs[outline].text.to_string(), "fn main\n");
    }

    /// What a server says of a call there is one way to make.
    fn one_way(label: &str) -> crate::workers::lsp::Overloads {
        ways(&[label], 0)
    }

    fn ways(labels: &[&str], shown: usize) -> crate::workers::lsp::Overloads {
        let all = labels.iter().map(|label| crate::workers::lsp::Signature { label: label.to_string(), active: None, doc: String::new() });
        crate::workers::lsp::Overloads { all: all.collect(), shown }
    }

    /// The text of the popup that is up, and what is between its arrows.
    fn popped(state: &AppState) -> (String, Option<String>) {
        let popup = &state.win().popups[0];
        let text = state.docs[state.views[&popup.id].doc].text.to_string();
        (text.trim().to_string(), popup.overloads.as_ref().map(|others| others.label()))
    }

    /// The arrows go through the overloads and around, in the box that is up,
    /// and what was turned to is kept for the next argument.
    #[test]
    fn the_arrows_go_through_the_overloads() {
        let (mut state, w, tab) = with_a_file();
        let say = |state: &mut AppState, shown| {
            state.refresh_signature(tab, &EditOp::Insert("(".into()), &w);
            let request = *state.asks.iter().find(|(_, ask)| ask.kind == Ask::Signature).expect("it asks").0;
            state.apply(Action::LspReply { request, reply: LspReply::Signature(ways(&["f(a)", "f(b)", "f(c)"], shown)) }, &w);
        };
        say(&mut state, 1);
        assert_eq!(popped(&state), ("f(b)".into(), Some("2 of 3".into())));
        let view = state.win().popups[0].id;
        assert_eq!(state.overloaded(), Some(view));
        state.apply(Action::TurnOverload { view, back: false }, &w);
        assert_eq!(popped(&state), ("f(c)".into(), Some("3 of 3".into())));
        state.apply(Action::TurnOverload { view, back: false }, &w);
        assert_eq!(popped(&state), ("f(a)".into(), Some("1 of 3".into())));
        assert_eq!(state.win().popups[0].id, view);
        assert!(state.win().popups[0].is_of_typing(), "still the caret's");
        say(&mut state, 1);
        assert_eq!(popped(&state), ("f(a)".into(), Some("1 of 3".into())), "kept");
    }

    /// A hover only counts them: an arrow asks for them inside the call, and
    /// goes where the call has none to tell.
    #[test]
    fn the_arrows_of_a_hover_ask_for_the_overloads() {
        for found in [true, false] {
            let (mut state, w, tab) = with_a_file();
            let doc = state.views[&tab].doc;
            state.docs[doc].text = Rope::from_str("a, g(1)");
            let request = ask(&mut state, tab, Ask::Hover);
            state.apply(Action::LspReply { request, reply: LspReply::Hover("function g(a): 1 (+2 overloads)".into()) }, &w);
            assert_eq!(popped(&state).1.as_deref(), Some("+2"));
            let view = state.win().popups[0].id;
            state.apply(Action::TurnOverload { view, back: false }, &w);
            state.apply(Action::TurnOverload { view, back: false }, &w);
            let asked: Vec<_> = state.asks.iter().filter(|(_, ask)| ask.kind == Ask::Signature).map(|(id, ask)| (*id, ask.anchor)).collect();
            let [(request, 5)] = asked[..] else { panic!("{asked:?}") };
            let reply = if found { LspReply::Signature(ways(&["g(a)", "g(b)", "g(c)"], 0)) } else { LspReply::Empty };
            state.apply(Action::LspReply { request, reply }, &w);
            assert_eq!(state.win().popups[0].id, view);
            assert_eq!(popped(&state).1.as_deref(), found.then_some("3 of 3"));
        }
    }

    /// The server the first popup was asked of answers these.
    fn answers(state: &mut AppState, next: &[Ask]) {
        let asked = state.win().popups[0].asked.clone().expect("the popup's own");
        let able = crate::workers::lsp::Abilities { next: next.to_vec(), ..Default::default() };
        state.able.insert((asked.language, asked.root), std::sync::Arc::new(able));
    }

    fn error_at(start: usize, end: usize, message: &str) -> document::Diagnostic {
        document::Diagnostic {
            said: Default::default(),
            line: 0,
            start_u16: start,
            end_line: 0,
            end_u16: end,
            severity: Severity::Error,
            message: message.into(),
            source: None,
            unused: false,
            deprecated: false,
            related: Vec::new(),
            page: None,
        }
    }

    /// The buttons under a hover are what its server answers, and there are none
    /// where all there is to say of the word is what is wrong with it.
    #[test]
    fn a_hover_offers_only_what_can_be_answered() {
        let offered = |said: &str, next: &[Ask]| -> Vec<String> {
            let (mut state, w, tab) = with_a_file();
            let doc = state.views[&tab].doc;
            let version = state.docs[doc].version;
            state.docs[doc].accept_diagnostics(version, Default::default(), vec![error_at(3, 7, "wrong")]);
            let request = ask(&mut state, tab, Ask::Hover);
            state.apply(Action::LspReply { request, reply: LspReply::Hover(said.into()) }, &w);
            assert_eq!(state.win().popups.len(), 1);
            if !said.is_empty() {
                answers(&mut state, next);
            }
            let ctx = egui::Context::default();
            let raw = egui::RawInput { screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0))), ..Default::default() };
            let mut words = Vec::new();
            for _ in 0..2 {
                let out = crate::testing::frame(&ctx, raw.clone(), |ui| {
                    let cx = crate::ui::Ctx { state: &state, tab: Some(tab), is_active_tab: true };
                    crate::ui::popup::show(&cx, ui, &state.win().popups[0], egui::pos2(100.0, 100.0));
                });
                words = out.shapes.iter().filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) => Some(text.galley.text().to_owned()),
                    _ => None,
                }).filter(|text| ["definition", "type", "implementation", "references"].contains(&text.as_str())).collect();
            }
            words
        };
        assert_eq!(offered("`main`", &[Ask::Definition, Ask::References]), ["definition", "references"]);
        assert!(offered("`main`", &[]).is_empty());
        assert!(offered("", &[]).is_empty());
    }

    /// Resting on a line's mark in the gutter says all that is wrong with it,
    /// what is under no character included, and it goes when the pointer does.
    #[test]
    fn a_mark_in_the_gutter_says_what_is_wrong_with_its_line() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let version = state.docs[doc].version;
        let past = state.docs[doc].line_range(0).1;
        state.docs[doc].accept_diagnostics(version, Default::default(), vec![error_at(3, 7, "a bad name"), error_at(past, past, "something is missing")]);
        let ctx = egui::Context::default();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 700.0));
        let mut time = 0.0;
        let mut rest = |state: &mut AppState, at: egui::Pos2| {
            let mut mark = None;
            for _ in 0..12 {
                time += 0.1;
                let raw = egui::RawInput { screen_rect: Some(screen), time: Some(time), events: vec![egui::Event::PointerMoved(at)], ..Default::default() };
                let mut actions = Vec::new();
                let out = crate::testing::frame(&ctx, raw, |ui| actions = crate::ui::render(state, ui));
                mark = out.shapes.iter().filter_map(|shape| match &shape.shape {
                    egui::Shape::Text(text) if text.galley.text() == crate::ui::icon::ERROR => Some(text.visual_bounding_rect().center()),
                    _ => None,
                }).min_by(|a, b| a.y.total_cmp(&b.y));
                for action in actions {
                    state.apply(action, &w);
                }
            }
            mark
        };
        let away = screen.center();
        let mark = rest(&mut state, away).expect("the line is marked");
        assert!(state.win().popups.is_empty());
        rest(&mut state, mark);
        let popup = state.win().popups.first().expect("the mark says nothing");
        assert_eq!(popup.kind, PopupKind::Problems);
        let id = popup.id;
        let said = state.docs[state.views[&id].doc].text.to_string();
        assert!(said.contains("a bad name") && said.contains("something is missing"), "{said:?}");
        rest(&mut state, mark);
        assert_eq!(state.win().popups.first().map(|popup| popup.id), Some(id), "asked again while it is up");
        rest(&mut state, away);
        assert!(state.win().popups.is_empty(), "it outlived the pointer");
    }

    /// The arrows are at the right of the row of buttons, and take no row of
    /// their own; a box with no buttons has the same row for them alone.
    #[test]
    fn the_arrows_are_at_the_right_of_the_buttons() {
        use egui::{Rect, Shape, pos2, vec2};
        let drawn = |hover: bool, text: &str| -> (Rect, Vec<(String, Rect)>) {
            let (mut state, w, tab) = with_a_file();
            if hover {
                let request = ask(&mut state, tab, Ask::Hover);
                state.apply(Action::LspReply { request, reply: LspReply::Hover(text.into()) }, &w);
            } else {
                state.refresh_signature(tab, &EditOp::Insert("(".into()), &w);
                let request = *state.asks.iter().find(|(_, ask)| ask.kind == Ask::Signature).expect("it asks").0;
                state.apply(Action::LspReply { request, reply: LspReply::Signature(ways(&["f(a)", "f(b)"], 0)) }, &w);
            }
            if hover {
                answers(&mut state, &crate::workers::lsp::ASKED_NEXT);
            }
            let ctx = egui::Context::default();
            let popup = state.win().popups[0].id;
            let mut texts = Vec::new();
            for _ in 0..3 {
                let raw = egui::RawInput { screen_rect: Some(Rect::from_min_size(pos2(0.0, 0.0), vec2(900.0, 700.0))), ..Default::default() };
                let out = crate::testing::frame(&ctx, raw, |ui| {
                    let cx = crate::ui::Ctx { state: &state, tab: Some(tab), is_active_tab: true };
                    crate::ui::popup::show(&cx, ui, &state.win().popups[0], pos2(100.0, 100.0));
                });
                texts = out.shapes.iter().filter_map(|shape| match &shape.shape {
                    Shape::Text(text) => Some((text.galley.text().to_owned(), Rect::from_min_size(text.pos, text.galley.size()))),
                    _ => None,
                }).collect();
            }
            (ctx.memory(|m| m.area_rect(egui::Id::unique(("popup", popup)))).expect("the popup"), texts)
        };
        let find = |texts: &[(String, Rect)], word: &str| texts.iter().find(|(text, _)| text == word).unwrap_or_else(|| panic!("no {word}: {texts:?}")).1;
        let (plain, _) = drawn(true, "function g(a): 1");
        let (hover, texts) = drawn(true, "function g(a): 1 (+2 overloads)");
        let (last, label) = (find(&texts, "references"), find(&texts, "+2"));
        assert!((last.center().y - label.center().y).abs() < 2.0, "{last} {label}");
        assert!(last.right() < label.left() && label.right() < hover.right(), "{last} {label} {hover}");
        assert_eq!(hover.height(), plain.height(), "a row of their own");

        let (signature, texts) = drawn(false, "");
        let label = find(&texts, "1 of 2");
        assert!(signature.contains_rect(label) && label.left() > signature.left(), "{label} {signature}");
    }

    /// The parameters of a call go when what is typed next is in none.
    #[test]
    fn a_signature_box_goes_with_its_call() {
        let (mut state, w, tab) = with_a_file();
        let signature = |state: &mut AppState, reply: LspReply| {
            state.refresh_signature(tab, &EditOp::Insert("(".into()), &w);
            let request = *state.asks.iter().find(|(_, ask)| ask.kind == Ask::Signature).expect("it asks").0;
            state.apply(Action::LspReply { request, reply }, &w);
            state.win().popups.len()
        };
        let said = one_way("main(a)");
        assert_eq!(signature(&mut state, LspReply::Signature(said)), 1);
        assert_eq!(signature(&mut state, LspReply::Failed("busy".into())), 1);
        assert_eq!(signature(&mut state, LspReply::Empty), 0);

        // A call inside another: its bracket is its end, typed or stepped over,
        // and what is asked then is about the one around it.
        let said = one_way;
        for text in ["f(g(", "f(g()"] {
            let doc = state.views[&tab].doc;
            state.docs[doc].text = Rope::from_str(text);
            state.views.get_mut(&tab).unwrap().set_cursor(4, false);
            assert_eq!(signature(&mut state, LspReply::Signature(said("g()"))), 1);
            state.edit(tab, EditOp::Insert(")".into()), &w);
            assert!(state.win().popups.is_empty(), "{text}");
            let request = *state.asks.iter().find(|(_, ask)| ask.kind == Ask::Signature).expect("asks about f").0;
            state.apply(Action::LspReply { request, reply: LspReply::Signature(said("f(a)")) }, &w);
            assert_eq!(state.win().popups.len(), 1);
        }
    }

    /// It is up for as long as the caret is in the call, wherever the pointer is.
    #[test]
    fn a_signature_box_stays_while_the_caret_is_in_the_call() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let said = || one_way("f(a, b)");
        for (to, stays) in [(8, true), (6, true), (10, true), (4, false), (13, false)] {
            state.docs[doc].text = Rope::from_str("let f(a, [b]);\nx");
            state.views.get_mut(&tab).unwrap().set_cursor(7, false);
            state.refresh_signature(tab, &EditOp::Insert("(".into()), &w);
            let request = *state.asks.iter().find(|(_, ask)| ask.kind == Ask::Signature).expect("it asks").0;
            state.apply(Action::LspReply { request, reply: LspReply::Signature(said()) }, &w);
            assert_eq!(state.win().popups.len(), 1);
            state.views.get_mut(&tab).unwrap().set_cursor(to, false);
            state.apply(Action::LspDecorationsStale, &w);
            assert_eq!(!state.win().popups.is_empty(), stays, "{to}");
        }
        // Text put in above it takes it along; a comma taken out is asked about.
        state.views.get_mut(&tab).unwrap().set_cursor(7, false);
        state.refresh_signature(tab, &EditOp::Insert("(".into()), &w);
        let request = *state.asks.iter().find(|(_, ask)| ask.kind == Ask::Signature).expect("it asks").0;
        state.apply(Action::LspReply { request, reply: LspReply::Signature(said()) }, &w);
        state.replace_runs(doc, vec![(0, 0, "// f(\n".into())], &w);
        assert_eq!(state.win().popups[0].anchor, 13);
        state.edit(tab, EditOp::Backspace, &w);
        assert!(state.asks.values().any(|ask| ask.kind == Ask::Signature));
    }

    /// JavaScript's signatures are written as TypeScript, and marked as such.
    #[test]
    fn the_argument_is_marked_in_a_signature_of_either_script() {
        for language in [Language::JavaScript, Language::TypeScript, Language::Tsx, Language::Rust] {
            let (mut state, w, tab) = with_a_file();
            let doc = state.views[&tab].doc;
            state.docs[doc].language = language;
            let request = ask(&mut state, tab, Ask::Signature);
            let mut signature = one_way("main(a, b)");
            signature.all[0].active = Some((5, 6));
            state.apply(Action::LspReply { request, reply: LspReply::Signature(signature) }, &w);
            let shown = state.views[&state.win().popups[0].id].doc;
            assert_eq!(state.docs[shown].emphasis.len(), 1, "{language:?}");
        }
    }

    /// Go To Anything lists what a walk found for the name, and Enter goes to
    /// the picked file with what followed the name.
    #[test]
    fn go_to_anything_walks_for_the_name_and_keeps_the_rest() {
        let (mut state, w, _tab) = with_a_file();
        state.apply(Action::OpenAnything("ma".into()), &w);
        state.apply(Action::SetPaletteQuery("main:3".into()), &w);
        let generation = match &state.win().palette.as_ref().unwrap().kind {
            palette::Kind::Anything { generation, walked, .. } => {
                assert_eq!(walked, "main");
                *generation
            }
            _ => panic!("not Go To Anything"),
        };
        state.apply(Action::FilesNamed { generation, paths: vec!["/p/src/main.rs".into()], done: true }, &w);
        let palette = state.win().palette.as_ref().unwrap();
        assert_eq!(palette.rows().len(), 1);
        match palette.answer() {
            Some(Action::GoAnywhere { path, rest }) => {
                assert_eq!(path, Some(PathBuf::from("/p/src/main.rs")));
                assert_eq!(rest, anything::Rest::Line(3, None));
            }
            _ => panic!("Enter goes nowhere"),
        }
        // A walk for a name no longer typed is not this palette's.
        state.apply(Action::SetPaletteQuery("other".into()), &w);
        state.apply(Action::FilesNamed { generation, paths: vec!["/p/x".into()], done: true }, &w);
        assert!(state.win().palette.as_ref().unwrap().rows().iter().all(|r| r.caption != "/p/x"));
    }

    /// Everything the status line says is kept, and the Log tab grows with it.
    #[test]
    fn the_log_tab_holds_what_the_status_line_said() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.set_status("first");
        state.apply(Action::ShowLog, &w);
        let doc = state.log.doc.unwrap();
        state.set_status("second");
        let text = state.docs[doc].text.to_string();
        let said: Vec<&str> = text.lines().filter_map(|line| line.split_whitespace().last()).collect();
        assert_eq!(said, ["second", "first"]);
        assert_eq!(text, state.log.text());
        assert_eq!(state.docs[doc].text.len_lines(), 3);
    }

    /// The top of the log stays in sight as it grows, and what is read further
    /// down stays where it is, with its caret, though the oldest go.
    #[test]
    fn the_log_tab_stays_at_its_top_or_at_what_is_being_read() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::ShowLog, &w);
        let (doc, tab) = (state.log.doc.unwrap(), state.active_tab_id().unwrap());
        for n in 0..log::KEPT {
            state.set_status(format!("line {n}"));
        }
        assert_eq!((state.views[&tab].cursor(), state.views[&tab].scroll_y), (0, 0.0));
        let at = state.docs[doc].text.line_to_char(9);
        let read = state.docs[doc].text.line(9).to_string();
        let end = state.docs[doc].len_chars();
        let view = state.views.get_mut(&tab).unwrap();
        view.set_carets(vec![Caret::at(0), Caret::at(at), Caret::at(end)]);
        view.scroll_y = 5.0;
        state.set_status("one more");
        let text = &state.docs[doc].text;
        let carets: Vec<usize> = state.views[&tab].carets().iter().map(|caret| caret.cursor).collect();
        assert_eq!(carets, [0, text.line_to_char(10), text.len_chars()]);
        assert_eq!(text.line(10), read);
        assert_eq!(state.views[&tab].scroll_y, 6.0);
        assert_eq!(*text, state.log.text());
    }

    /// What is wrong with the user's syntaxes is on the status line and in the
    /// log, once, however often the folder loads again; and that it was put right.
    #[test]
    fn syntax_warnings_are_said_once() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let load = |state: &mut AppState, warnings: &[&str]| {
            let warnings = warnings.iter().map(|one| one.to_string()).collect();
            state.apply(Action::SyntaxesListed { names: Vec::new(), identity: None, warnings }, &w);
        };
        load(&mut state, &[]);
        assert_eq!(state.win().status, "");
        load(&mut state, &["syntax 'A': one", "syntax 'B': two"]);
        assert!(state.win().status.starts_with("2 warnings"), "{}", state.win().status);
        let log = state.log.text();
        assert!(log.contains("'A': one") && log.contains("'B': two"), "{log}");
        load(&mut state, &["syntax 'A': one", "syntax 'B': two"]);
        assert_eq!(state.log.text(), log);
        load(&mut state, &["syntax 'B': two"]);
        assert_eq!(state.win().status, "syntax 'B': two");
        load(&mut state, &[]);
        assert!(state.win().status.contains("without a warning"));
    }

    /// Shrinking walks back the expands, and only while nothing else moved the carets.
    #[test]
    fn a_selection_shrinks_back_the_way_it_grew() {
        let (w, _rx) = Workers::new();
        let (mut state, tab, _doc) = folded_state();
        state.views.get_mut(&tab).unwrap().set_cursor(14, false);
        state.apply(Action::ExpandSelection(tab), &w);
        let word = state.views[&tab].carets()[0].range();
        state.apply(Action::ExpandSelection(tab), &w);
        assert_ne!(state.views[&tab].carets()[0].range(), word);
        state.apply(Action::ShrinkSelection(tab), &w);
        assert_eq!(state.views[&tab].carets()[0].range(), word);
        state.apply(Action::ShrinkSelection(tab), &w);
        assert_eq!(state.views[&tab].carets()[0].range(), (14, 14));
        state.views.get_mut(&tab).unwrap().set_cursor(2, false);
        state.apply(Action::ShrinkSelection(tab), &w);
        assert_eq!(state.views[&tab].carets()[0].range(), (2, 2), "nothing to go back to");
    }

    /// The project's symbols are asked as the name is typed, one question at
    /// a time: what is typed while one is out is asked once it lands.
    #[test]
    fn project_symbols_are_asked_one_question_at_a_time() {
        let (mut state, w, tab) = with_a_file();
        let here = state.docs[state.views[&tab].doc].path.clone().unwrap();
        let out = |state: &AppState| -> Vec<u64> {
            state.asks.iter().filter(|(_, a)| a.kind == Ask::Named).map(|(id, _)| *id).collect()
        };
        state.apply(Action::OpenPalette(palette::Kind::ProjectSymbol { view: tab, asked: Vec::new() }), &w);
        let first = out(&state);
        assert_eq!(first.len(), 1, "opening it asks");
        state.apply(Action::SetPaletteQuery("ma".into()), &w);
        state.apply(Action::SetPaletteQuery("main".into()), &w);
        assert_eq!(out(&state), first, "nothing more goes out while one is answered");

        let found = crate::workers::lsp::Declared {
            name: "main".into(),
            kind: 12,
            container: "crate".into(),
            loc: crate::workers::lsp::Loc { path: here, line: 0, character: 3 },
        };
        state.apply(Action::LspReply { request: first[0], reply: LspReply::Named(vec![found]) }, &w);
        let palette = state.win().palette.as_ref().expect("the palette stays up");
        assert_eq!(palette.rows().len(), 1);
        assert_eq!(palette.rows()[0].mark, Some(palette::Mark::Symbol(12)));
        let again = out(&state);
        assert_eq!(again.len(), 1, "what was typed meanwhile is asked");
        assert_ne!(again, first);

        state.apply(Action::LspReply { request: again[0], reply: LspReply::Empty }, &w);
        assert!(out(&state).is_empty(), "the answer is for what is typed now");
        assert!(state.win().palette.as_ref().unwrap().rows().is_empty());
    }

    /// What is declared is asked of every server running, each about its own
    /// project, and one that cannot say is no news where another could.
    #[test]
    fn project_symbols_come_from_every_server_running() {
        let (mut state, w, tab) = with_a_file();
        let other = Some(PathBuf::from("/www/other"));
        // Two languages of one server are one server.
        for language in [Language::TypeScript, Language::JavaScript] {
            state.lsp.insert((language, other.clone()), LspStatus::Running("tls".into()));
        }
        state.lsp.insert((Language::Go, other.clone()), LspStatus::Stopped);
        state.apply(Action::OpenPalette(palette::Kind::ProjectSymbol { view: tab, asked: Vec::new() }), &w);
        let out = |state: &AppState, root: &Root| {
            let of = |a: &PendingAsk| a.kind == Ask::Named && a.asked.as_ref().is_some_and(|asked| asked.root == *root);
            state.asks.iter().filter(|(_, a)| of(a)).map(|(id, _)| *id).collect::<Vec<u64>>()
        };
        let mine = server(&state, state.views[&tab].doc).1;
        let (own, theirs) = (out(&state, &mine), out(&state, &other));
        assert_eq!((own.len(), theirs.len()), (1, 1));

        let found = |name: &str| crate::workers::lsp::Declared {
            name: name.into(),
            kind: 12,
            container: String::new(),
            loc: crate::workers::lsp::Loc { path: "/www/other/a.ts".into(), line: 0, character: 0 },
        };
        state.apply(Action::LspReply { request: theirs[0], reply: LspReply::Named(vec![found("there")]) }, &w);
        state.apply(Action::LspReply { request: own[0], reply: LspReply::Failed("no".into()) }, &w);
        assert_eq!(state.win().palette.as_ref().map(|p| p.rows().len()), Some(1));
        assert!(!state.win().status.contains("no"), "{}", state.win().status);

        // One that answers first leaves what the other said before in place.
        state.apply(Action::SetPaletteQuery("t".into()), &w);
        let own = out(&state, &mine);
        state.apply(Action::LspReply { request: own[0], reply: LspReply::Named(vec![found("two")]) }, &w);
        assert_eq!(state.win().palette.as_ref().map(|p| p.rows().len()), Some(2));
    }

    /// What a server says is about a file for as long as the file is with
    /// that server, in that project.
    #[test]
    fn a_complaint_from_a_server_the_file_is_not_with_is_not_taken() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].lsp_open = true;
        let path = state.docs[doc].path.clone().unwrap();
        let own = server(&state, doc).0;
        for by in [(own.clone(), Some(PathBuf::from("/elsewhere"))), ("another".into(), None)] {
            assert!(!state.docs[doc].is_served_by(&by));
            state.apply(Action::Diagnostics { by, path: path.clone(), version: None, said: Default::default(), items: Vec::new() }, &w);
            assert!(state.docs[doc].diagnostics.get().is_none(), "taken");
        }
        state.apply(Action::Diagnostics { by: (own, None), path, version: None, said: Default::default(), items: Vec::new() }, &w);
        assert!(state.docs[doc].diagnostics.get().is_some());
    }

    /// A server's word goes to the window its files are in, whichever window
    /// the user has gone to; and a question there leaves a dialog here alone.
    #[test]
    fn a_server_speaks_in_the_window_its_files_are_in() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].lsp_open = true;
        let by = server(&state, doc);
        let first = state.window;
        let second = state.open_window();
        state.window = second;
        state.apply(Action::LspSaid { by: by.clone(), text: "out of disk".into() }, &w);
        assert_eq!(state.window, second);
        assert_eq!(state.win_by(first).map(|win| win.status.as_str()), Some("out of disk"));
        assert_ne!(state.win().status, "out of disk");

        let question = |message: &str| {
            let mut asked = ServerQuestion::about(&by.0);
            asked.root = by.1.clone();
            Action::LspQuestion { asked, message: message.into(), choices: Vec::new() }
        };
        state.apply(question("one"), &w);
        state.apply(question("two"), &w);
        assert!(state.win().dialog.is_none());
        assert_eq!(state.win_by(first).and_then(|win| win.dialog.as_ref()).map(|d| d.message.as_str()), Some("one"));
        assert_eq!(state.server_questions.len(), 1);
    }

    /// A sidebar shown, hidden or dragged is one window's: the other keeps its
    /// own, no setting moves, and each comes back as it was left.
    #[test]
    fn each_window_has_a_sidebar_of_its_own() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let (settings, width) = (state.settings().clone(), state.metrics().sidebar_width);
        let first = state.window;
        state.apply(Action::SetSidebarWidth(333.0), &w);
        state.apply(Action::NewWindow, &w);
        let second = state.window;
        assert_eq!(state.sidebar_width(), 333.0, "a new window starts as the one it came from");
        state.apply(Action::ToggleSidebar, &w);
        state.apply(Action::SetSidebarWidth(9999.0), &w);
        assert!(!state.sidebar_visible());
        assert_eq!(state.sidebar_width(), crate::user::theme::SIDEBAR_WIDTH.max);
        state.window = first;
        assert!(state.sidebar_visible());
        assert_eq!(state.sidebar_width(), 333.0);
        assert_eq!(*state.settings(), settings);
        assert_eq!(state.metrics().sidebar_width, width);

        let text = serde_json::to_string(&state.session()).unwrap();
        let mut back = AppState::default();
        back.restore_session(serde_json::from_str(&text).unwrap(), &w);
        let answers = |state: &AppState, id| state.win_by(id).map(|win| win.sidebar);
        assert_eq!(back.windows[0].sidebar, answers(&state, first).unwrap());
        assert_eq!(back.windows[1].sidebar, answers(&state, second).unwrap());

        // Back to what the settings say is no answer at all.
        state.window = second;
        state.apply(Action::ToggleSidebar, &w);
        assert_eq!(state.win().sidebar.visible, None);
    }

    /// What a settings file changes about the colouring colours what is open
    /// again, however it was changed: nothing about the text did.
    #[test]
    fn a_hand_edited_answer_about_colouring_colours_again() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].highlights.inflight = false;
        let read = |settings: Settings| {
            crate::user::Read::Settings(crate::user::settings::Read { settings, errors: Vec::new(), unreadable: Vec::new() })
        };
        state.put_user_read(read(Settings { font_size: 20.0, ..state.settings().clone() }), &w);
        assert!(!state.docs[doc].highlights.inflight, "nothing about the colouring moved");
        let preview = !state.settings().color_preview;
        state.put_user_read(read(Settings { color_preview: preview, ..state.settings().clone() }), &w);
        assert!(state.docs[doc].highlights.inflight);
    }

    /// A window that goes takes its folders with it, and a file still open
    /// under one of them is with the server of where it is now.
    #[test]
    fn closing_a_window_moves_its_files_to_the_project_they_are_in_now() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let first = state.window;
        state.apply(shown_root("/www"), &w);
        let second = state.open_window();
        state.window = second;
        state.apply(shown_root("/www/lib"), &w);
        let doc = opened(&mut state, "/www/lib/a.py");
        no_project(&mut state, doc);
        state.notify_lsp_open(doc, &w);
        let was = state.docs[doc].lsp_root.clone();
        state.window = first;
        state.open_doc_tab(doc);
        state.close_window(second, &w);
        let now = state.root_of(&state.docs[doc]);
        assert_ne!(was, now, "the test closes a folder that was the project");
        assert_eq!((state.docs[doc].lsp_open, &state.docs[doc].lsp_root), (true, &now));
        assert_eq!(state.window, first);
    }

    /// Several places is a list to choose from; one place is a jump.
    #[test]
    fn locations_become_a_list_or_a_jump() {
        let (mut state, w, tab) = with_a_file();
        let here = state.docs[state.views[&tab].doc].path.clone().unwrap();
        let loc = |line: usize| crate::workers::lsp::Loc {
            path: here.clone(),
            line,
            character: 0,
        };

        // Where a name is used goes to the palette — a list to pick from —
        // with a row per place.
        let used = ask(&mut state, tab, Ask::References);
        state.apply(
            Action::LspReply {
                request: used,
                reply: LspReply::Locations(vec![loc(0), loc(1)]),
            },
            &w,
        );
        let palette = state.win().palette.as_ref().expect("references opened no palette");
        assert!(matches!(palette.kind, palette::Kind::Locations));
        assert_eq!(palette.rows().len(), 2);
        assert!(state.win().popups.is_empty());
        state.apply(Action::ClosePalette, &w);

        // And so does every other query that answers with several places:
        // what implements a name is the same shape of answer as where it is
        // used, so it is read in the same list rather than in a popup of its
        // own.
        let many = ask(&mut state, tab, Ask::Implementation);
        state.apply(
            Action::LspReply {
                request: many,
                reply: LspReply::Locations(vec![loc(0), loc(1)]),
            },
            &w,
        );
        let palette = state.win().palette.as_ref().expect("implementations opened no palette");
        assert!(matches!(palette.kind, palette::Kind::Locations));
        assert_eq!(palette.rows().len(), 2);
        assert!(state.win().popups.is_empty(), "a list to pick from is the palette, not a popup");
        state.apply(Action::ClosePalette, &w);

        // One place is not a list to choose from: go there, in the tab that
        // asked, with nothing put up over it.
        let one = ask(&mut state, tab, Ask::Definition);
        state.apply(
            Action::LspReply {
                request: one,
                reply: LspReply::Locations(vec![loc(0)]),
            },
            &w,
        );
        assert!(state.win().popups.is_empty(), "one place is a jump, not a box over the text");
        assert!(state.win().palette.is_none());
        assert_eq!(state.docs[state.views[&tab].doc].line_of(state.views[&tab].cursor()), 0);
    }

    /// Closing a tab with changes in it does not close it: the question goes
    /// to a dialog, and until it is answered the tab — and the work in it — is
    /// exactly where it was. A tab with nothing to lose closes at once, and
    /// the window goes with the last of them.
    #[test]
    fn closing_a_modified_tab_asks_before_it_closes() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        state.apply(Action::NewFile, &w);
        let first = state.win().tabs[0].id;
        assert_eq!(state.win().tabs.len(), 2);

        // Untouched: nothing to ask about.
        state.apply(Action::CloseTab(1), &w);
        assert_eq!(state.win().tabs.len(), 1);

        state.apply(
            Action::Edit {
                tab: first,
                op: EditOp::Insert("asd".into()),
            },
            &w,
        );
        state.apply(Action::CloseTab(0), &w);
        assert_eq!(
            state.win().tabs.len(),
            1,
            "the tab stays up while the question is out"
        );

        // "Don't Save" is what actually closes it — and it was the last tab,
        // so the window it was in goes too. This is the only window, which
        // makes that the editor going.
        state.apply(Action::CloseView(first), &w);
        assert!(state.win().tabs.is_empty());
        assert!(state.should_quit);
    }

    /// A tab is where it was looking as much as it is its file: the scroll,
    /// every caret and the per-view preferences come back with it, both from
    /// "reopen closed tab" and from a session written on the way out.
    #[test]
    fn a_reopened_tab_comes_back_where_it_was_looking() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str(&"line\n".repeat(200));
        let path = state.docs[doc].path.clone().unwrap();

        {
            let view = state.views.get_mut(&tab).unwrap();
            view.scroll_y = 120.0;
            view.set_carets(vec![Caret::at(10), Caret::at(40)]);
            view.prefs.word_wrap = Some(true);
            view.prefs.minimap = Some(false);
        }
        // What a session would write, before anything is closed.
        let written = state.session();
        assert_eq!(written.tabs.len(), 1);
        assert_eq!(written.tabs[0].view.carets.len(), 2);

        somewhere_else_to_look(&mut state);
        state.apply(Action::CloseTab(0), &w);
        // Gone, leaving the blank tab it was closed in front of.
        assert_eq!(state.win().tabs.len(), 1);

        // Reopened by hand. The file is not on disk, so the document is put
        // back the way the open path would have — what matters here is that
        // the view state was waiting for it.
        assert_eq!(state.reopening.len(), 0);
        state.apply(Action::ReopenClosedTab, &w);
        assert!(
            state.reopening.contains_key(&(state.window, path.clone())),
            "the view is waiting for the file it belongs to"
        );
        let doc = state.docs.insert(Document::new(
            Some(path.clone()),
            Rope::from_str(&"line\n".repeat(200)),
        ));
        state.open_doc_tab(doc);
        let back = state.active_tab_id().unwrap();
        let view = &state.views[&back];
        assert_eq!(view.scroll_y, 120.0);
        assert_eq!(view.carets().len(), 2);
        assert_eq!(view.carets()[0].cursor, 10);
        assert_eq!(view.prefs.word_wrap, Some(true));
        assert_eq!(view.prefs.minimap, Some(false));
        assert!(
            state.reopening.is_empty(),
            "it is taken, so the next view of the same file starts fresh"
        );
    }

    /// A finger moving the text a pixel at a time moves it as far down in a
    /// file as at its top.
    #[test]
    fn a_slow_scroll_moves_millions_of_lines_down() {
        let (mut state, w, _rx, tab) = with_text(&"\n".repeat(6_000_000));
        state.settings_mut().smooth_scrolling = true;
        state.apply(Action::ScrollTo { tab, y: 5_000_000.0, x: 0.0, follow: false }, &w);
        for _ in 0..40 {
            state.apply(Action::Scroll { tab, dx: 0.0, dy: 0.05 }, &w);
        }
        let moved = state.views[&tab].scroll_y - 5_000_000.0;
        assert!((moved - 2.0).abs() < 1e-3, "{moved}");
    }

    /// Two windows onto one file are two places in it, and a restart keeps
    /// both, even one cut short by quitting again before the file was read.
    #[test]
    fn two_windows_on_one_file_each_come_back_to_their_own_place() {
        let (w, _rx) = Workers::new();
        let path = PathBuf::from("/p/a.txt");
        let looking_at = |line: f64| crate::user::session::TabSession {
            path: Some(path.clone()),
            view: crate::user::session::ViewSession { scroll_y: line, carets: vec![(5, 5)], ..Default::default() },
            ..Default::default()
        };
        let session = Session {
            tabs: vec![looking_at(20.0)],
            windows: vec![crate::user::session::WindowSession { tabs: vec![looking_at(69.0)], ..Default::default() }],
            ..Default::default()
        };
        let mut quit = AppState::default();
        quit.apply(Action::RestoreSession(Box::new(session)), &w);
        let again = quit.session();
        assert_eq!(again.tabs[0].view.scroll_y, 20.0);
        assert_eq!(again.windows[0].tabs[0].view.scroll_y, 69.0);

        let mut back = AppState::default();
        back.apply(Action::RestoreSession(Box::new(again)), &w);
        back.apply(Action::FileLoaded { path: path.clone(), text: Rope::from_str(&"line\n".repeat(200)), disk: None }, &w);
        let places: Vec<f64> = back.windows.iter().map(|win| back.views[&win.active_tab_id().unwrap()].scroll_y).collect();
        assert_eq!(places, [20.0, 69.0]);
        assert!(back.reopening.is_empty() && back.doc_by_path(&path).is_some());
        assert_eq!(back.docs.len(), 1, "and still one buffer");
    }

    /// Closing a tab is something you did *here*. Undoing it brings the file
    /// back to the window that lost it, the window next door has nothing to
    /// undo — and both stacks are still there after a restart.
    #[test]
    fn a_closed_tab_belongs_to_the_window_that_closed_it() {
        let (mut state, w, tab) = with_a_file();
        let path = state.docs[state.views[&tab].doc].path.clone().unwrap();
        let first = state.win().id;
        state.views.get_mut(&tab).unwrap().scroll_y = 33.0;

        state.apply(Action::NewWindow, &w);
        let second = state.win().id;
        state.apply(Action::FocusWindow(first), &w);
        // Something else to be left looking at: a window whose last tab is
        // closed goes with it, and this test is about the stack it keeps.
        state.apply(Action::NewFile, &w);
        state.apply(Action::CloseTab(0), &w);

        assert_eq!(state.win_by(first).unwrap().closed.len(), 1);
        assert!(
            state.win_by(second).unwrap().closed.is_empty(),
            "the other window did not close anything"
        );

        // The window that never closed anything has nothing to reopen, and
        // does not reach into the one that did.
        state.apply(Action::FocusWindow(second), &w);
        state.apply(Action::ReopenClosedTab, &w);
        assert!(state.reopening.is_empty());
        assert_eq!(state.win_by(first).unwrap().closed.len(), 1);

        // Written out and read back: the stack comes back where it was, with
        // the view it was closed at.
        let written = state.session();
        assert_eq!(written.closed.len(), 1);
        assert_eq!(written.closed[0].path, Some(path.clone()));
        assert_eq!(written.closed[0].view.scroll_y, 33.0);
        assert!(written.windows[0].closed.is_empty());

        let mut back = AppState::default();
        back.apply(Action::RestoreSession(Box::new(written)), &w);
        assert_eq!(back.win().closed.len(), 1);
        back.apply(Action::ReopenClosedTab, &w);
        assert_eq!(
            back.reopening.get(&(back.window, path.clone())).map(|reopening| reopening.view.scroll_y),
            Some(33.0),
            "reopening it lands where the tab was looking when it went"
        );
    }

    /// A file opened long after it was closed still comes back where it was:
    /// `closed` holds the last thirty-two tabs, and this holds the file
    /// itself, for as long as the ceiling lets it.
    #[test]
    fn a_file_reopened_from_scratch_lands_where_it_was_left() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str(&"line\n".repeat(200));
        let path = state.docs[doc].path.clone().unwrap();
        {
            let view = state.views.get_mut(&tab).unwrap();
            view.scroll_y = 90.0;
            view.set_carets(vec![Caret::at(25), Caret::at(60)]);
            view.prefs.word_wrap = Some(true);
        }
        state.apply(Action::CloseTab(0), &w);

        // Far more files than the undo-close list holds go by, so nothing of
        // that tab is left anywhere but `places`.
        for i in 0..40 {
            let other = state.docs.insert(Document::new(
                Some(PathBuf::from(format!("/tmp/filler-{i}.rs"))),
                Rope::from_str("x\n"),
            ));
            state.open_doc_tab(other);
            state.apply(Action::CloseTab(0), &w);
        }
        assert!(
            !state.win().closed.iter().any(|c| c.path.as_deref() == Some(path.as_path())),
            "the tab itself is long gone from the undo-close list"
        );

        // Opened again the ordinary way — a read that produced a document.
        let doc = state.docs.insert(Document::new(
            Some(path.clone()),
            Rope::from_str(&"line\n".repeat(200)),
        ));
        state.open_doc_tab(doc);
        let view = &state.views[&state.active_tab_id().unwrap()];
        assert_eq!(view.scroll_y, 90.0);
        assert_eq!(view.carets().len(), 2);
        assert_eq!(view.carets()[1].cursor, 60);
        assert_eq!(view.prefs.word_wrap, Some(true), "and how it was being read");

        // A *second* view of the file that is now open starts where a new view
        // starts: the place is where the file was left, and it has not been
        // left — it is on screen.
        state.open_doc_tab(doc);
        let second = &state.views[&state.active_tab_id().unwrap()];
        assert_eq!(second.scroll_y, 0.0);
        assert_eq!(second.carets().len(), 1);
    }

    /// The places survive the round trip through the file the editor writes on
    /// the way out, and a file that is still open is in it too — the session
    /// is not always read, and a tab open at the end is the freshest look
    /// anyone had at that file.
    #[test]
    fn what_is_open_at_the_end_is_remembered_as_a_place() {
        let (mut state, _w, tab) = with_a_file();
        let path = state.docs[state.views[&tab].doc].path.clone().unwrap();
        state.views.get_mut(&tab).unwrap().scroll_y = 42.0;

        let places = crate::user::places::decode(&state.places().encode());
        assert_eq!(places.get(&path).unwrap().scroll_y, 42.0);
    }

    /// The tree is per window: a second window comes up showing what the first
    /// one showed, and from then on the two disagree freely. What the disk
    /// said stays shared — one listing and one watch per folder, however many
    /// windows are looking at it.
    #[test]
    fn each_window_has_its_own_tree_over_one_set_of_listings() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let here = crate::testing::temp_root().to_path_buf();
        state.apply(shown_root(here.clone()), &w);
        let first = state.win().id;

        state.apply(Action::NewWindow, &w);
        let second = state.win().id;
        assert_eq!(
            state.win_by(second).unwrap().tree.roots(),
            state.win_by(first).unwrap().tree.roots(),
            "a new window opens on the folders the one it came from was showing"
        );
        assert!(
            state.win_by(second).unwrap().tree.selection().is_empty(),
            "what is picked is a gesture, and the new window has had none"
        );

        // The second window closes the root. The first still has it, so the
        // listings and the watch under it are as live as they were.
        state.apply(Action::RemoveTreeRoot(here.clone()), &w);
        assert!(state.win_by(second).unwrap().tree.roots().is_empty());
        assert_eq!(state.win_by(first).unwrap().tree.roots(), vec![here.clone()]);
        assert!(state.covered_anywhere(&here));

        // And a session carries each window's sidebar separately.
        let session = state.session();
        assert_eq!(session.tree_roots, vec![here]);
        assert!(session.windows[0].tree_roots.is_empty());
    }

    /// A row of the folder list puts its folder in the sidebar, though nothing
    /// here has listed it yet; one already there, or a file, does nothing.
    #[test]
    fn a_folder_picked_from_the_list_is_shown() {
        use crate::keymap::command::{Command, Target};
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let folder = PathBuf::from("/somewhere/never-listed");
        state.folders = vec![folder.clone()];
        let click = |state: &AppState, path: &Path| Command::Promote.to_action_for(state, &Target::Paths(vec![path.to_path_buf()]));
        assert!(matches!(click(&state, &folder), Some(Action::AddTreeRoot(path)) if path == folder));
        assert!(click(&state, Path::new("/somewhere/a-tab.rs")).is_none());
        state.apply(shown_root(folder.clone()), &w);
        assert!(click(&state, &folder).is_none());
    }

    /// A root the user shut comes back shut. Roots arrive expanded — asking to
    /// see a folder is asking to see what is in it — so the session saying
    /// nothing about one has to mean "closed", not "however it happens to
    /// arrive".
    #[test]
    fn a_root_that_was_collapsed_stays_collapsed_across_a_restart() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let here = crate::testing::temp_root().to_path_buf();
        state.apply(shown_root(here.clone()), &w);
        assert!(state.win().tree.is_expanded(&here, &here));
        state.apply(Action::ToggleDir { root: None, path: here.clone() }, &w);
        assert!(!state.win().tree.is_expanded(&here, &here));

        let session = state.session();
        assert_eq!(session.tree_roots, vec![here.clone()]);
        assert!(!session.open.iter().any(|(root, path)| *root == here && *path == here));

        let mut back = AppState::default();
        back.apply(Action::RestoreSession(Box::new(session)), &w);
        assert_eq!(back.win().tree.roots(), vec![here.clone()]);
        assert!(
            !back.win().tree.is_expanded(&here, &here),
            "the root was closed, so it opens closed"
        );

        // And the other way round: one left open comes back open.
        back.apply(Action::ToggleDir { root: None, path: here.clone() }, &w);
        let session = back.session();
        assert!(session.open.iter().any(|(root, path)| *root == here && *path == here));
        let mut again = AppState::default();
        again.apply(Action::RestoreSession(Box::new(session)), &w);
        assert!(again.win().tree.is_expanded(&here, &here));
    }

    /// The rest of what a window was doing comes back too: the folder its
    /// dialogs open on, what its sidebar had picked, and how far its tab strip
    /// was pushed along. Without them a restored window is one where the first
    /// Save As lands somewhere unrelated and nothing is selected.
    #[test]
    fn a_window_comes_back_where_it_was_looking() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let here = crate::testing::temp_root().to_path_buf();
        let inside = here.join("a-file-that-need-not-exist.rs");
        state.apply(shown_root(here.clone()), &w);
        state.win_mut().last_dir = Some(here.clone());
        state
            .win_mut()
            .tree
            .set_selection(vec![Place::new(here.clone(), inside.clone())]);
        state.win_mut().tab_scroll = 120.0;

        // Through the file, comments and all, rather than the struct alone.
        let text = serde_json::to_string(&state.session()).unwrap();
        let session: Session = crate::user::jsonc::from_str(&text).unwrap();
        assert_eq!(session.picked, vec![(here.clone(), inside.clone())]);

        let mut back = AppState::default();
        back.apply(Action::RestoreSession(Box::new(session)), &w);
        assert_eq!(back.win().last_dir, Some(here.clone()));
        assert_eq!(
            back.win().tree.selection(),
            [Place::new(here.clone(), inside.clone())]
        );
        assert_eq!(
            back.win().tree.anchor(),
            Some(&Place::new(here.clone(), inside)),
            "and a shift-click has somewhere to measure from"
        );
        // The strip has no width in a test, so the offset waits rather than
        // being clamped to nothing by a bar that has not drawn a tab yet.
        assert_eq!(back.win().tab_scroll, 120.0);
    }

    /// A selection nothing in the sidebar leads to is not restored: the user
    /// could neither see it nor clear it, and every command that acts on the
    /// selection would be acting on a row that is not there.
    #[test]
    fn a_selection_outside_the_roots_is_dropped() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let here = crate::testing::temp_root().to_path_buf();
        state.apply(shown_root(here.clone()), &w);
        state
            .win_mut()
            .tree
            .set_selection(vec![Place::new("/somewhere", "/somewhere/else.rs")]);

        let mut back = AppState::default();
        back.apply(Action::RestoreSession(Box::new(state.session())), &w);
        assert!(
            back.win().tree.selection().is_empty(),
            "and nothing is picked in its place: adding a root does not select it"
        );
    }

    /// Locating a file says where it is. It scrolls the row into view and
    /// tints it, and the rows the user had gathered are still gathered — a
    /// question about one file is not an answer about the selection.
    #[test]
    fn locating_a_file_says_where_it_is_without_picking_it() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let here = crate::disk::real(crate::testing::temp_root()).unwrap();
        let picked = here.join("what-the-user-was-doing.rs");
        let wanted = here.join("where-is-this.rs");
        state.win_mut().tree.add_root(here.clone(), true);

        state.win_mut().tree.expand(&crate::state::filetree::Place::root(here.clone()));
        state
            .win_mut()
            .tree
            .set_selection(vec![Place::new(here.clone(), picked.clone())]);

        state.apply(Action::RevealInTree(wanted.clone()), &w);
        assert_eq!(
            state.win().tree.selection(),
            [Place::new(here.clone(), picked)],
            "the selection is untouched"
        );
        // The panel is asked to centre that row and point at it — one
        // request, which is also what says the answer is on screen.
        assert_eq!(
            state.win().tree.asked(),
            Some((crate::state::filetree::Ask::Locate, wanted.as_path()))
        );

        // And it stands until the panel says it has been answered.
        state.apply(Action::TreeAskDone, &w);
        assert!(state.win().tree.asked().is_none());
    }

    /// The sidebar's chords mean the sidebar, and only while it has the
    /// keyboard. Unresolved they are `None`, which is what leaves the key
    /// unconsumed for the editor — a bare Down is a row here and a line there,
    /// and neither file has to know about the other.
    #[test]
    fn the_trees_chords_are_the_trees_only_while_it_has_the_keyboard() {
        use crate::keymap::Command;
        use crate::state::filetree::{DirListing, FsEntry};
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let root = PathBuf::from("/p");
        state.win_mut().tree.add_root(root.clone(), true);

        state.win_mut().tree.expand(&crate::state::filetree::Place::root(root.clone()));
        state.tree_cache.listed(
            root.clone(),
            DirListing {
                entries: ["a.rs", "b.rs"]
                    .into_iter()
                    .map(|name| FsEntry {
                        path: root.join(name),
                        name: name.into(),
                        is_dir: false,
                        is_link: false,
                    })
                    .map(std::sync::Arc::new)
                    .collect(),
                ..Default::default()
            },
        );

        // Working in the editor: the tree's commands resolve to nothing, so
        // the chords they are on are never eaten.
        assert_eq!(state.win().pane, Pane::Editor);
        assert!(!state.tree_has_keyboard());
        let down = Command::TreeMove { back: false, extend: false };
        assert!(down.to_action(&state).is_none());

        // Going there is a command like any other, and the keyboard follows.
        state.apply(
            Action::RunCommand(Command::Focus(Pane::Sidebar)),
            &w,
        );
        assert!(state.tree_has_keyboard());
        assert!(down.to_action(&state).is_some());

        // Down from nothing lands on the first row — the root — and picks it.
        state.apply(Action::TreeMove { back: false, extend: false }, &w);
        assert_eq!(
            state.win().tree.cursor().map(|at| at.path.clone()),
            Some(root.clone())
        );
        // Right steps into a folder that is already open, which is the same
        // key doing the same thing one level down.
        state.apply(Action::TreeExpand, &w);
        assert_eq!(
            state.win().tree.selection(),
            [Place::new(root.clone(), root.join("a.rs"))]
        );
        state.apply(Action::TreeMove { back: false, extend: false }, &w);
        assert_eq!(
            state.win().tree.selection(),
            [Place::new(root.clone(), root.join("b.rs"))]
        );

        // Shift extends from the anchor rather than moving it, exactly as a
        // shift-click does: two rows picked, and the cursor on the far end.
        state.apply(Action::TreeMove { back: true, extend: true }, &w);
        assert_eq!(
            state.win().tree.selection(),
            [
                Place::new(root.clone(), root.join("a.rs")),
                Place::new(root.clone(), root.join("b.rs")),
            ]
        );
        assert_eq!(
            state.win().tree.cursor().map(|at| at.path.clone()),
            Some(root.join("a.rs"))
        );

        // And the keyboard goes back to the editor when asked, which puts the
        // tree's chords out of reach again.
        state.apply(Action::FocusPane(Pane::Editor), &w);
        assert!(!state.tree_has_keyboard());
        assert!(down.to_action(&state).is_none());
    }

    /// Where each of the three clipboard events belongs, which is the whole of
    /// why pasting text in the editor once stopped working.
    ///
    /// The backend hands them to us instead of the key press. The sidebar has
    /// no other way to hear them, so its map reads them as chords. The
    /// editor's map must not: `Event::Paste` carries the text the buffer is
    /// waiting for, and a map that claimed it would eat the text *and* send
    /// `paste` off to ask the clipboard for files, find none, ask the backend
    /// to paste again, and be handed the same event back — a document that
    /// never receives what was pasted into it.
    #[test]
    fn the_clipboard_events_belong_to_the_sidebar_and_never_to_the_text() {
        use crate::keymap::command::Target;
        use crate::keymap::{Command, Keymap};
        let mut state = AppState::default();
        let root = PathBuf::from("/p");
        state.win_mut().tree.add_root(root.clone(), true);

        state.win_mut().tree.expand(&crate::state::filetree::Place::root(root.clone()));
        state
            .win_mut()
            .tree
            .set_selection(vec![Place::new(root.clone(), root.join("a.rs"))]);

        let fire = |state: &AppState, keymap: &Keymap, event: egui::Event, target: &Target| {
            let ctx = egui::Context::default();
            ctx.begin_pass(egui::RawInput {
                events: vec![event],
                ..Default::default()
            });
            let actions = keymap.dispatch_for(state, &ctx, target);
            let left = ctx.input(|i| i.events.clone());
            let _ = crate::testing::end_frame(&ctx);
            (actions, left)
        };

        // The editor's map leaves all three alone — text pasted into a document
        // reaches the document.
        for event in [
            egui::Event::Paste("hello".into()),
            egui::Event::Cut,
            egui::Event::Copy,
        ] {
            let (actions, left) = fire(&state, &Keymap::default(), event.clone(), &Target::None);
            assert!(actions.is_empty(), "{event:?} was claimed by the editor's map");
            assert_eq!(
                left,
                std::slice::from_ref(&event),
                "{event:?} was eaten before the buffer saw it"
            );
        }

        // The sidebar's map takes all three, because nothing else in the
        // sidebar is listening for them and there is no key press to bind.
        for (event, op) in [
            (egui::Event::Cut, ClipOp::Cut),
            (egui::Event::Copy, ClipOp::Copy),
            (egui::Event::Paste("hello".into()), ClipOp::Paste),
        ] {
            let (actions, left) = fire(&state, &Keymap::built_in(crate::keymap::Layer::Tree), event, &Target::Selection);
            assert!(left.is_empty(), "the sidebar claimed it and left it behind");
            assert!(matches!(
                actions.as_slice(),
                [Action::FileClipboard { op: fired, .. }] if *fired == op
            ));
        }

        // And with nothing picked the sidebar has nothing to act on, so it does
        // not claim them either — the chord goes on to whatever wants it.
        state.win_mut().tree.set_selection(Vec::new());
        let (actions, left) = fire(&state, &Keymap::built_in(crate::keymap::Layer::Tree), egui::Event::Cut, &Target::Selection);
        assert!(actions.is_empty());
        assert_eq!(left.len(), 1);

        // The key press, meanwhile, is the case the patched backend creates: a
        // clipboard with files and no text at all. That one *is* bound, in both
        // maps, and resolves to a paste that asks what the clipboard holds.
        assert!(matches!(
            Command::parse("paste", &serde_json::Value::Null),
            Ok(Command::Paste)
        ));
    }

    /// What was cut is drawn as leaving — the rows named, and everything a cut
    /// folder holds, since those are going with it. A copy replaces the cut, a
    /// paste spends it, and a file that moves takes its mark along.
    #[test]
    fn what_was_cut_is_marked_until_it_is_pasted() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let cut = |state: &mut AppState, op: ClipOp, paths: &[&str]| {
            state.apply(
                Action::FileClipboard {
                    op,
                    paths: paths.iter().map(PathBuf::from).collect(),
                },
                &w,
            );
        };

        cut(&mut state, ClipOp::Cut, &["/p/src", "/p/z.rs"]);
        assert!(state.is_cut(Path::new("/p/src")));
        assert!(state.is_cut(Path::new("/p/z.rs")));
        // A folder takes what is under it, however deep.
        assert!(state.is_cut(Path::new("/p/src/deep/a.rs")));
        // And nothing else, including a name that merely starts the same way.
        assert!(!state.is_cut(Path::new("/p/srcs.rs")));
        assert!(!state.is_cut(Path::new("/p")));
        assert!(!state.is_cut(Path::new("/p/a.rs")));

        // A file that moves keeps its mark, at the name it has now — the row
        // that is leaving is the same row wherever it got to.
        state.apply(
            Action::PathMoved {
                from: PathBuf::from("/p/src"),
                to: PathBuf::from("/p/lib"),
            },
            &w,
        );
        assert!(state.is_cut(Path::new("/p/lib/deep/a.rs")));
        assert!(!state.is_cut(Path::new("/p/src/deep/a.rs")));

        // A copy is not a move: the clipboard holds one thing, and the rows
        // that were leaving are not any more.
        cut(&mut state, ClipOp::Copy, &["/p/a.rs"]);
        assert!(!state.is_cut(Path::new("/p/lib")));
        assert!(!state.is_cut(Path::new("/p/a.rs")));

        // And a paste spends a cut, as it does in a file manager — once it has
        // been confirmed, which `a_paste_into_the_tree_asks_first` is about.
        cut(&mut state, ClipOp::Cut, &["/p/z.rs"]);
        assert!(state.is_cut(Path::new("/p/z.rs")));
        state.apply(
            Action::PastePaths {
                cut: true,
                items: vec![(PathBuf::from("/p/z.rs"), PathBuf::from("/p/elsewhere/z.rs"))],
                conflicts: Vec::new(),
                confirmed: true,
            },
            &w,
        );
        assert!(!state.is_cut(Path::new("/p/z.rs")));
    }

    /// Something in front of the tree has the keyboard before the tree does.
    /// A palette answers to its own arrows and a dialog is modal, and both come
    /// up over a sidebar the user was working in — so "the pane is the sidebar"
    /// is not enough to make Delete mean the rows behind them.
    #[test]
    fn nothing_reaches_the_tree_through_what_is_in_front_of_it() {
        use crate::keymap::Command;
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.win_mut().tree.add_root(crate::testing::temp_root().to_path_buf(), true);

        state.win_mut().tree.expand(&crate::state::filetree::Place::root(crate::testing::temp_root().to_path_buf()));
        state.apply(Action::FocusPane(Pane::Sidebar), &w);
        assert!(state.tree_has_keyboard());

        // The palette is a list with its own up and down.
        state.apply(Action::OpenPalette(palette::Kind::Command), &w);
        assert!(!state.tree_has_keyboard());
        assert!(Command::TreeMove { back: false, extend: false }
            .to_action(&state)
            .is_none());
        state.apply(Action::ClosePalette, &w);
        assert!(state.tree_has_keyboard());

        // And a dialog is modal: what is behind it is not being worked in,
        // whatever the pane last said.
        state.win_mut().dialog = Some(crate::state::dialog::Dialog::confirm(
            "Delete?",
            "Delete these rows?",
            crate::state::dialog::Button::cancel("Delete"),
        ));
        assert!(!state.tree_has_keyboard());

        // A hidden sidebar is no rows to be talking about, and showing it
        // again is the tree again: there is nothing else it could be showing.
        state.win_mut().dialog = None;
        state.settings_mut().sidebar_visible = false;
        assert!(!state.tree_has_keyboard());
        state.settings_mut().sidebar_visible = true;
        assert!(state.tree_has_keyboard());
    }

    /// A click on a row is data too: the tree looks up the chord in its own
    /// mousemap and resolves what it finds against the row that was hit. The
    /// row and not the path — a folder promoted out of a root you are still
    /// showing is on screen twice, and picking one of them is not picking the
    /// other.
    #[test]
    fn a_click_on_a_row_resolves_through_the_trees_mousemap() {
        use crate::keymap::command::Target;
        use crate::keymap::{Button, Command};
        use egui::Modifiers;
        let mut state = AppState::default();
        let root = PathBuf::from("/p");
        let inside = PathBuf::from("/p/nested");
        state.win_mut().tree.add_root(root.clone(), true);

        state.win_mut().tree.expand(&crate::state::filetree::Place::root(root.clone()));
        state.win_mut().tree.add_root(inside.clone(), false);
        let deep = inside.join("a.rs");

        // The three gestures, as the shipped map has them.
        let chord = |modifiers: Modifiers, count: u8| {
            state
                .keymaps
                .get(Layer::Tree)
                .click(modifiers, Button::Left, count)
                .cloned()
                .expect("nothing bound")
        };
        assert_eq!(chord(Modifiers::NONE, 1), Command::Select(SelectMode::Replace));
        assert_eq!(
            chord(crate::keymap::PRIMARY, 1),
            Command::Select(SelectMode::Toggle)
        );
        assert_eq!(
            chord(Modifiers::SHIFT, 1),
            Command::Select(SelectMode::Range)
        );
        assert_eq!(chord(Modifiers::NONE, 2), Command::Open);

        // Resolved against the row: the root travels with the path, so the
        // copy of the file that was clicked is the copy that is picked.
        let target = Target::Row(Place::new(inside.clone(), &deep));
        assert!(matches!(
            chord(Modifiers::NONE, 1).to_action_for(&state, &target),
            Some(Action::SelectPath { root: Some(root), path, mode: SelectMode::Replace })
                if root == inside && path == deep
        ));
        // And a double click opens that one file — not the selection, which is
        // what the same command means when a key fires it in the sidebar.
        assert!(matches!(
            chord(Modifiers::NONE, 2).to_action_for(&state, &target),
            Some(Action::OpenPaths(paths)) if paths == [deep.clone()]
        ));

        // The same command with no row named still means the selection, which
        // is how a chord in `keymap-tree.json` reaches the rows that are
        // picked without naming any of them.
        state
            .win_mut()
            .tree
            .set_selection(vec![Place::new(root.clone(), root.join("b.rs"))]);
        assert!(matches!(
            Command::Open.to_action_for(&state, &Target::Selection),
            Some(Action::OpenPaths(paths)) if paths == [root.join("b.rs")]
        ));
    }

    /// "New file here" from a chord needs a *here*: one picked row, which is
    /// the folder itself or the folder holding the file. With nothing picked or
    /// with several there is nothing to mean, so the command resolves to
    /// nothing — and a chord that resolves to nothing is not eaten, which is
    /// how Ctrl+N goes on making a new buffer.
    #[test]
    fn new_file_here_needs_one_row_to_mean_here() {
        use crate::keymap::command::Target;
        use crate::keymap::Command;
        use crate::state::filetree::{DirListing, FsEntry};
        let mut state = AppState::default();
        let root = PathBuf::from("/p");
        state.win_mut().tree.add_root(root.clone(), true);

        state.win_mut().tree.expand(&crate::state::filetree::Place::root(root.clone()));
        state.tree_cache.listed(
            root.clone(),
            DirListing {
                entries: [("src", true), ("a.rs", false), ("b.rs", false)]
                    .into_iter()
                    .map(|(name, is_dir)| FsEntry {
                        path: root.join(name),
                        name: name.into(),
                        is_dir,
                        is_link: false,
                    })
                    .map(std::sync::Arc::new)
                    .collect(),
                ..Default::default()
            },
        );
        let pick = |state: &mut AppState, names: &[&str]| {
            let places = names
                .iter()
                .map(|name| Place::new(root.clone(), root.join(name)))
                .collect();
            state.win_mut().tree.set_selection(places);
        };
        let here = |state: &AppState| {
            Command::NewFileHere.to_action_for(state, &Target::Selection)
        };

        // Nothing picked: nothing to mean.
        assert!(here(&state).is_none());

        // A folder is itself…
        pick(&mut state, &["src"]);
        assert!(matches!(here(&state), Some(Action::NewFileIn(dir)) if dir == root.join("src")));

        // …and a file is the folder it is in. Answered from the listing that
        // put the row on screen, so the UI thread never stats a path.
        pick(&mut state, &["a.rs"]);
        assert!(matches!(here(&state), Some(Action::NewFileIn(dir)) if dir == root));

        // Several rows: no saying which, so the chord is left alone.
        pick(&mut state, &["a.rs", "b.rs"]);
        assert!(here(&state).is_none());
        assert!(Command::NewFolderHere
            .to_action_for(&state, &Target::Selection)
            .is_none());
    }

    /// A preference belongs to the editor, not to a window. A second window
    /// is a second place you are working, not a second opinion about where the
    /// sidebar goes — so changing one in either window changes it in both, and
    /// the file says so.
    #[test]
    fn a_preference_is_the_editors_and_not_a_windows() {
        use crate::state::action::Side;
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::SetSidebarSide(Side::Left), &w);

        state.apply(Action::NewWindow, &w);
        let second = state.win().id;
        assert_eq!(state.settings().sidebar_side, Side::Left);

        // Changed in the second window, and it is the editor's answer.
        state.apply(Action::SetSidebarSide(Side::Right), &w);
        state.apply(Action::SetFontSize(22.0), &w);
        assert_eq!(state.settings().sidebar_side, Side::Right);
        assert_eq!(state.settings().font_size, 22.0);
        state.apply(Action::CloseWindow(second), &w);
        assert_eq!(
            state.settings().sidebar_side,
            Side::Right,
            "and it does not go back when the window that said it does"
        );
        assert_eq!(state.settings().font_size, 22.0);
    }

    /// How big a window was and where it sat comes back with it — for the
    /// first window, which is what `main` builds the viewport from, and for
    /// every other one, which the frame loop builds as it draws them.
    ///
    /// The *restored* size, not the maximized one: a window remembered at the
    /// size of the screen is a window that un-maximizes to the size of the
    /// screen, which is a shape nobody chose.
    #[test]
    fn a_window_comes_back_the_size_it_was() {
        use crate::user::session::{Desktop, Geometry};
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let first = state.windows[0].id;
        state.apply(Action::NewWindow, &w);
        let second = state.win().id;

        let one = Geometry { x: 20.0, y: 40.0, w: 900.0, h: 700.0, maximized: false, desktop: None };
        // The second one was left filling the screen, and what it un-maximizes
        // to is remembered beside that rather than instead of it.
        let two = Geometry { x: -1200.0, y: 0.0, w: 640.0, h: 480.0, maximized: true, desktop: Some(Desktop(u128::MAX - 7)) };
        state.apply(Action::WindowGeometry(first, one), &w);
        state.apply(Action::WindowGeometry(second, two), &w);
        state.apply(Action::WindowDesktop(second, Desktop(u128::MAX - 7)), &w);

        // By way of the file.
        let session = serde_json::from_str(&serde_json::to_string(&state.session()).unwrap()).unwrap();
        let session: crate::user::session::Session = session;
        assert_eq!(session.geometry, one);
        assert_eq!(session.windows[0].geometry, two);

        let mut back = AppState::default();
        back.restore_session(session, &w);
        assert_eq!(back.windows[0].geometry, one);
        assert_eq!(back.windows[1].geometry, two);
        // The second window is *built* with it — the first one was already
        // built by `main`, from the same field, before there was a window to
        // ask. A position on the monitor to the left is an ordinary position.
        assert_eq!(back.windows[1].placed, Some(two));
        assert_eq!(two.size(), Some([640.0, 480.0]));
        assert_eq!(two.pos(), Some([-1200.0, 0.0]));
        // A session that never had any — a first ever start, or a hand-edited
        // file — says nothing rather than a window one point across.
        assert_eq!(Geometry::default().size(), None);
        assert_eq!(Geometry::default().pos(), None);
    }

    /// A session carries what a window was *doing*, and nothing about how the
    /// editor looks: that is one answer for the program, in `settings.json`,
    /// and a window coming back is not a second opinion about it.
    #[test]
    fn a_session_carries_no_preferences_of_its_own() {
        use crate::state::action::Side;
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewWindow, &w);
        state.apply(Action::SetSidebarSide(Side::Left), &w);
        state.apply(Action::SetFontSize(22.0), &w);

        let session = state.session();

        // Start again, with a `settings.json` that has been edited since. Both
        // windows come back wearing exactly what it says.
        let mut back = AppState::default();
        let file = Settings { tab_width: 8, font_size: 11.0, ..Default::default() };
        back.apply_settings(file);
        back.restore_session(session, &w);

        assert_eq!(back.windows.len(), 2);
        assert_eq!(back.settings().font_size, 11.0);
        assert_eq!(back.settings().tab_width, 8);
        assert_eq!(back.settings().sidebar_side, Settings::default().sidebar_side);
    }

    /// Re-reading `settings.json` — a save, a watcher event, another of our
    /// files changing — is the file saying what the editor is, and there is
    /// nowhere else for an answer to have been kept.
    #[test]
    fn a_reload_is_what_the_file_says() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewWindow, &w);
        state.apply(Action::SetFontSize(22.0), &w);

        let file = Settings { font_size: 9.0, tab_width: 8, ..Default::default() };
        state.apply_settings(file);

        assert_eq!(state.settings().font_size, 9.0);
        assert_eq!(state.settings().tab_width, 8);
    }

    /// Two windows are two places you are working. Opening a folder in one
    /// leaves the other showing what it was showing — its tree, its searches
    /// and its language servers — and each file talks to the server rooted at
    /// the folder that holds it, whichever window happens to be showing it.
    #[test]
    fn each_window_works_in_its_own_folders() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let first = state.win().id;
        state.win_mut().tree.add_root(PathBuf::from("/a"), true);

        state.apply(Action::NewWindow, &w);
        let second = state.win().id;
        assert_eq!(
            state.folders(),
            vec![PathBuf::from("/a")],
            "a new window comes up showing what the one it came from shows"
        );
        state.win_mut().tree.add_root(PathBuf::from("/b"), true);
        assert_eq!(
            state.win_by(first).unwrap().tree.roots(),
            [PathBuf::from("/a")],
            "and the window it came from is untouched"
        );

        // A file is filed under the folder that holds it, not under the window
        // that is in front.
        assert_eq!(state.folder_for(Path::new("/a/src/x.rs")), Some(PathBuf::from("/a")));
        assert_eq!(state.folder_for(Path::new("/b/src/x.rs")), Some(PathBuf::from("/b")));
        // Under neither: its own folder, and never the window in front — that
        // guess is what rooted a server at whatever was open at the time.
        assert_eq!(
            state.folder_for(Path::new("/elsewhere/x.rs")),
            Some(PathBuf::from("/elsewhere"))
        );
        // And the innermost of two that both hold it — a folder opened inside
        // another one is its own project.
        state.win_mut().tree.add_root(PathBuf::from("/a/inner"), true);
        assert_eq!(
            state.folder_for(Path::new("/a/inner/x.rs")),
            Some(PathBuf::from("/a/inner"))
        );

        // The document keeps the root it was announced under, so a change can
        // never land on a server that never heard of the file.
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/a/src/x.rs")),
            Rope::from_str("fn main() {}\n"),
        ));
        announce(&mut state, doc, &w);
        assert_eq!(state.docs[doc].lsp_root, Some(PathBuf::from("/a")));
        state.window = second;
        state.notify_lsp_change(doc, &w);
        assert_eq!(
            state.docs[doc].lsp_root,
            Some(PathBuf::from("/a")),
            "looking at it from the other window does not move it"
        );

        // And a session carries the folders per window, which is the whole of
        // what a window was working in.
        let session = state.session();
        assert_eq!(session.tree_roots, vec![PathBuf::from("/a")]);
        assert_eq!(
            session.windows[0].tree_roots,
            vec![PathBuf::from("/a/inner"), PathBuf::from("/b"), PathBuf::from("/a")]
        );
    }

    /// "Which folder" has one answer and it is the sidebar's. A search, a
    /// find, a new file and a shortened path all ask it, and every one of them
    /// used to answer with the one folder the window was opened on — skipping
    /// folders that were on the screen the whole time.
    #[test]
    fn every_folder_on_show_is_a_folder_being_worked_in() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        assert!(state.folders().is_empty(), "nothing open, nothing to search");

        state.win_mut().tree.add_root(PathBuf::from("/p"), false);
        state.win_mut().tree.add_root(PathBuf::from("/q"), true);
        // Sidebar order, which is the order the user put them in, and the one
        // asked for last is at the top.
        assert_eq!(
            state.folders(),
            vec![PathBuf::from("/q"), PathBuf::from("/p")]
        );
        // A folder already on show is not added twice, and does not move.
        state.win_mut().tree.add_root(PathBuf::from("/p"), true);
        assert_eq!(
            state.folders(),
            vec![PathBuf::from("/q"), PathBuf::from("/p")]
        );

        // A search with nothing scoped says it covers all of them, and one
        // scoped to a folder names exactly what was pointed at. The words on
        // the shelf are the scope: there is nowhere else it is written down.
        assert_eq!(state.scope_words(&[]), "q, p");
        assert_eq!(
            state.scope_words(&[PathBuf::from("/q/src")]),
            "src"
        );

        // A path is shortened against the folder it is really in, whichever of
        // them that is.
        assert_eq!(
            state.relative_path(Path::new("/q/src/main.rs")),
            PathBuf::from("src/main.rs")
        );
        // And a new file lands in a folder on show when nothing else says.
        let _ = w;
        assert_eq!(state.cwd(), Some(PathBuf::from("/q")));
    }

    /// A folder in the sidebar is a project, not decoration. A file under it
    /// belongs to it — not to the folder this window happens to have been
    /// opened on, which is where a `pota` file's server ended up rooted in
    /// this editor's own `md/`, answering nothing about anything.
    #[test]
    fn a_folder_on_show_is_the_project_of_the_files_under_it() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.win_mut().tree.add_root(PathBuf::from("/editor/md"), true);
        let path = PathBuf::from("/pota/src/lib/reactive.js");
        let doc = state
            .docs
            .insert(Document::new(Some(path.clone()), Rope::from_str("let a = 1\n")));
        state.open_doc_tab(doc);
        announce(&mut state, doc, &w);
        // Inside no folder on show, so its own folder — never `/editor/md`,
        // which is a folder somebody else is working in and is exactly where a
        // `pota` file's server used to end up.
        assert_eq!(state.docs[doc].lsp_root, Some(PathBuf::from("/pota/src/lib")));

        // Now the folder is on the screen. The file is inside it, so that is
        // its project, and the deeper of two nested roots wins.
        state.win_mut().tree.add_root(PathBuf::from("/pota"), false);
        state.win_mut().tree.add_root(PathBuf::from("/pota/src"), false);
        assert_eq!(
            state.folder_containing(&path),
            Some(PathBuf::from("/pota/src"))
        );
        state.resync_lsp_roots(&w);
        assert_eq!(state.docs[doc].lsp_root, Some(PathBuf::from("/pota/src")));

        // A file under none of them is inside none of them, and is rooted at
        // its own folder rather than at anybody else's.
        let loose = PathBuf::from("/elsewhere/x.js");
        assert_eq!(state.folder_containing(&loose), None);
        assert_eq!(state.folder_for(&loose), Some(PathBuf::from("/elsewhere")));
    }

    /// A second window comes and goes; the file in the first one keeps talking
    /// to the server it has been talking to all along.
    ///
    /// This is what "the language server stops working when you close the
    /// other window" was: a file under no project took its root from whichever
    /// window was in front, so opening a folder in a second window moved it
    /// there and closing that window moved it back — and the question went to
    /// a server that had never been told about the file, which spawned an
    /// empty one to answer nothing.
    #[test]
    fn a_file_in_no_project_keeps_its_server_when_a_window_comes_and_goes() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        // A window with no folder open: a file was opened on its own, so its
        // root is its own folder and nobody else's.
        let path = PathBuf::from("/x/a.js");
        let doc = state
            .docs
            .insert(Document::new(Some(path.clone()), Rope::from_str("let a = 1\n")));
        state.open_doc_tab(doc);
        announce(&mut state, doc, &w);
        assert_eq!(state.docs[doc].lsp_root, Some(PathBuf::from("/x")));
        assert_eq!(state.query_root(doc, &path, Language::JavaScript), Some(PathBuf::from("/x")));

        // A second window, working in a project of its own.
        state.apply(Action::NewWindow, &w);
        let second = state.win().id;
        state.win_mut().tree.add_root(PathBuf::from("/y"), true);
        state.resync_lsp_roots(&w);
        assert_eq!(
            state.docs[doc].lsp_root,
            Some(PathBuf::from("/x")),
            "another window's project is not this file's"
        );

        // And gone again. The file never moved, so neither does the question.
        state.apply(Action::CloseWindow(second), &w);
        assert!(state.docs[doc].lsp_open, "the file is still announced");
        assert_eq!(
            state.query_root(doc, &path, Language::JavaScript),
            Some(PathBuf::from("/x")),
            "the question goes to the server that has the file"
        );

        // A file that really is inside the new project does move into it —
        // that is the case the re-announcing exists for.
        let inside = PathBuf::from("/z/b.js");
        let other = state
            .docs
            .insert(Document::new(Some(inside.clone()), Rope::from_str("let b = 2\n")));
        state.open_doc_tab(other);
        announce(&mut state, other, &w);
        state.win_mut().tree.add_root(PathBuf::from("/z"), true);
        state.resync_lsp_roots(&w);
        assert_eq!(state.docs[other].lsp_root, Some(PathBuf::from("/z")));
        assert_eq!(
            state.docs[doc].lsp_root,
            Some(PathBuf::from("/x")),
            "and the one outside it stays put"
        );

        // A document announced under a project that has since been closed is
        // still asked of that server: it is the one holding the file. What the
        // windows would say about the path now is not the question.
        state.docs[doc].lsp_root = Some(PathBuf::from("/gone"));
        assert_eq!(state.folder_for(&path), Some(PathBuf::from("/x")));
        assert_eq!(state.query_root(doc, &path, Language::JavaScript), Some(PathBuf::from("/gone")));
    }

    /// A folder arriving is a folder arriving *beside* what is there. Every
    /// route one comes by — dropped on the window, opened from a file manager,
    /// handed over by another process, picked out of the dialog, named on the
    /// command line — adds, and none of them takes the sidebar away.
    ///
    /// This is what `SetWorkspace` used to do to every one of them: it called
    /// `FileTree::reset`, so dropping a folder on the window silently closed
    /// the ones the user had assembled.
    #[test]
    fn a_folder_arriving_is_added_and_never_replaces_what_is_there() {
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(shown_root(PathBuf::from("/a")), &w);
        state.apply(shown_root(PathBuf::from("/b")), &w);
        assert_eq!(state.folders(), vec![PathBuf::from("/b"), PathBuf::from("/a")]);

        // A directory arriving through `open_path` — a drop, a file manager,
        // another process — is a root, not a reset. A real one, because
        // `open_path` asks the disk whether it is a folder.
        let dropped = crate::testing::temp_root().join("murci-test-dropped");
        std::fs::create_dir_all(&dropped).unwrap();
        let dropped = crate::disk::real(&dropped).unwrap();
        state.apply(Action::OpenPath(dropped.clone()), &w);
        pump(&mut state, &w, &rx, |state| state.folders().len() == 3);
        assert_eq!(
            state.folders(),
            vec![dropped, PathBuf::from("/b"), PathBuf::from("/a")],
            "the folder dropped is on top and the others are still there"
        );
    }

    /// `Open Folder` is the one thing that resets, and it is only ever asked
    /// for by name: close what is on the sidebar and work on this instead.
    /// It is reset *and add* — the adding is the same `AddTreeRoot` every
    /// other route uses, so there is no second way to put a folder up.
    #[test]
    fn open_folder_closes_what_is_there_and_shows_the_one_asked_for() {
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(shown_root(PathBuf::from("/a")), &w);
        state.apply(shown_root(PathBuf::from("/b")), &w);
        // A file open in one of them, to show what is *not* closed with it.
        let doc = state.docs.insert(Document::new(
            Some(PathBuf::from("/a/x.rs")),
            Rope::from_str("fn main() {}\n"),
        ));
        state.open_doc_tab(doc);
        let tabs = state.win().tabs.len();

        state.apply(Action::OpenFolder(PathBuf::from("/c")), &w);
        pump(&mut state, &w, &rx, |state| !state.folders().is_empty());
        assert_eq!(
            state.folders(),
            vec![PathBuf::from("/c")],
            "the folder asked for, and nothing else"
        );
        assert_eq!(state.win().tabs.len(), tabs, "closing a folder closes no file");
    }

    /// A folder asked for by name gets a window showing *that* folder. A new
    /// window comes up showing what the one it came from shows — right for a
    /// second window onto the same work, wrong for a folder handed over by
    /// another process, which would arrive with somebody else's projects
    /// beside it. That is what `ipc` sends `OpenFolder` for.
    #[test]
    fn a_folder_handed_over_gets_a_window_showing_only_it() {
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(shown_root(PathBuf::from("/a")), &w);
        state.apply(shown_root(PathBuf::from("/b")), &w);

        // What `ipc::handoff` sends for `murci /c` at a running editor.
        state.apply(Action::NewWindow, &w);
        assert_eq!(
            state.folders(),
            vec![PathBuf::from("/b"), PathBuf::from("/a")],
            "a new window inherits the sidebar, which is why the reset is here"
        );
        state.apply(Action::OpenFolder(PathBuf::from("/c")), &w);
        pump(&mut state, &w, &rx, |state| !state.folders().is_empty());
        assert_eq!(state.folders(), vec![PathBuf::from("/c")]);
    }

    /// A file a language server sent us to keeps that server. A definition in
    /// a dependency — the cargo registry, Go's module cache — is under no
    /// folder on the sidebar, and the server that named it is the one that has
    /// it in its VFS. Announcing it to a root worked out from its own path
    /// instead starts a second server that has never seen a manifest, and one
    /// of those per dependency looked into.
    #[test]
    fn a_file_a_server_sent_us_to_keeps_that_server() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(shown_root(PathBuf::from("/project")), &w);
        let dep = PathBuf::from("/home/me/.cargo/registry/src/serde-1.0.219/src/lib.rs");
        let doc = state
            .docs
            .insert(Document::new(Some(dep.clone()), Rope::from_str("pub fn de() {}\n")));
        state.open_doc_tab(doc);

        // What the path alone would say: its own folder, which has no
        // manifest above it and is nobody's project.
        assert_eq!(
            state.folder_for(&dep),
            Some(PathBuf::from("/home/me/.cargo/registry/src/serde-1.0.219/src"))
        );

        // What the jump says: the server that sent us there.
        state.senders.insert(dep.clone(), PathBuf::from("/project"));
        announce(&mut state, doc, &w);
        assert_eq!(state.docs[doc].lsp_root, Some(PathBuf::from("/project")));

        // The next time the editor runs as well.
        let tab = state.window_session(state.win()).tabs.remove(0);
        assert_eq!(tab.sender.as_deref(), Some(Path::new("/project")));
        let mut later = AppState::default();
        later.restore_tab(tab, &w);
        assert_eq!(later.senders.get(&dep), Some(&PathBuf::from("/project")));

        // And a file reached by anything else is not affected by it: a search
        // hit or a place come back to is a path on the disk, nothing more.
        let other = PathBuf::from("/elsewhere/y.rs");
        let doc = state
            .docs
            .insert(Document::new(Some(other.clone()), Rope::from_str("fn y() {}\n")));
        state.open_doc_tab(doc);
        announce(&mut state, doc, &w);
        assert_eq!(state.docs[doc].lsp_root, Some(PathBuf::from("/elsewhere")));
    }

    fn opened(state: &mut AppState, path: &str) -> DocId {
        let doc = state.docs.insert(Document::new(Some(path.into()), Rope::from_str("let a = 1\n")));
        state.open_doc_tab(doc);
        doc
    }

    /// One folder on the sidebar, projects in it with nothing to do with each
    /// other: a server each.
    #[test]
    fn projects_in_one_folder_have_a_server_each() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(shown_root("/www"), &w);
        for project in ["/www/one", "/www/two"] {
            let doc = opened(&mut state, &format!("{project}/src/a.ts"));
            state.notify_lsp_open(doc, &w);
            assert!(!state.docs[doc].lsp_open, "announced before it is known where to");
            in_project(&mut state, doc, Some(project.into()), &w);
            assert_eq!(state.docs[doc].lsp_root, Some(project.into()));
            // The folder is not the project, however often it is asked.
            state.resync_lsp_roots(&w);
            assert_eq!(state.docs[doc].lsp_root, Some(project.into()));
        }
        // Their servers' states outlive their files, as the servers do.
        let running = LspStatus::Running("x".into());
        for root in ["/www/one", "/gone"] {
            state.apply(Action::LspStatusChanged { language: Language::TypeScript, root: Some(root.into()), status: running.clone() }, &w);
        }
        while !state.win().tabs.is_empty() && state.docs.len() > 1 {
            state.apply(Action::CloseTab(0), &w);
        }
        state.sync_lsp_roots(&w);
        assert_eq!(state.lsp_status(Language::TypeScript, &Some("/www/one".into())), running);
        assert_eq!(state.lsp_status(Language::TypeScript, &Some("/gone".into())), LspStatus::NotConfigured);
    }

    /// A question about a file whose project is still being looked for goes
    /// out when it is found, to the server there; a save does not wait.
    #[test]
    fn a_question_waits_for_the_project() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let doc = opened(&mut state, "/www/one/a.ts");
        let view = state.active_tab_id().unwrap();
        for at in [1, 4] {
            state.apply(Action::LspQuery { view, kind: Ask::Hover, at: Some(at), auto: false }, &w);
        }
        assert!(state.asks.is_empty());
        assert_eq!(state.unasked.len(), 1, "the later of two of a kind");
        in_project(&mut state, doc, Some("/www/one".into()), &w);
        assert!(state.unasked.is_empty());
        assert_eq!(state.asks.len(), 1);
        let asked = state.asks.values().next().and_then(|ask| ask.asked.clone()).expect("asked");
        assert_eq!((asked.root, asked.character), (Some("/www/one".into()), 4));
    }

    /// Typed in meanwhile, the place it was about is another.
    #[test]
    fn a_question_does_not_wait_past_an_edit() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let doc = opened(&mut state, "/www/one/a.ts");
        let view = state.active_tab_id().unwrap();
        state.apply(Action::LspQuery { view, kind: Ask::Hover, at: Some(4), auto: false }, &w);
        state.docs[doc].apply_edit(&document::Edit { start: 0, removed: String::new(), inserted: "x".into() });
        in_project(&mut state, doc, None, &w);
        assert!(state.unasked.is_empty() && state.asks.is_empty());
    }

    /// A project that appears, or goes, takes its open files with it.
    #[test]
    fn a_manifest_that_comes_or_goes_moves_the_files_under_it() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(shown_root("/www"), &w);
        let doc = opened(&mut state, "/www/one/a.ts");
        announce(&mut state, doc, &w);
        assert_eq!(state.docs[doc].lsp_root, Some("/www".into()));
        let key = (PathBuf::from("/www/one/a.ts"), Language::TypeScript);

        let touch = |path: &str| Action::FsChanged(vec![(path.into(), crate::workers::lsp::Touch::Created)]);
        for elsewhere in ["/www/two/package.json", "/www/one/b.ts"] {
            state.apply(touch(elsewhere), &w);
            assert!(!state.projects[&key].asking, "{elsewhere}");
        }
        state.apply(touch("/www/one/package.json"), &w);
        assert!(state.projects[&key].asking);
        assert!(state.docs[doc].lsp_open, "served by the old one until it is known");
        // Again meanwhile: once more, after the answer.
        state.apply(touch("/www/one/node_modules"), &w);
        in_project(&mut state, doc, Some("/www/one".into()), &w);
        assert!(state.projects[&key].asking);
        assert_eq!(state.docs[doc].lsp_root, Some("/www/one".into()));
        in_project(&mut state, doc, None, &w);
        assert!(!state.projects[&key].asking);
        assert_eq!(state.docs[doc].lsp_root, Some("/www".into()));
        assert!(state.docs[doc].lsp_open);

        // And one nobody saw arrive is found when the file is looked at.
        state.shown_told.clear();
        state.sync_showing(&w);
        assert!(state.projects[&key].asking);
    }

    /// A jump into another project on show is a file of that project; one into
    /// a dependency stays with who uses it, after a crash as well.
    #[test]
    fn a_jump_lands_on_the_server_the_file_belongs_to() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(shown_root("/www"), &w);
        let sender = PathBuf::from("/www/one/packages/a");
        for (path, project, expected) in [
            ("/www/two/a.ts", "/www/two", "/www/two"),
            ("/www/one/node_modules/x/index.d.ts", "/www/one", "/www/one/packages/a"),
            ("/cache/x/index.ts", "/cache/x", "/www/one/packages/a"),
        ] {
            let doc = opened(&mut state, path);
            state.senders.insert(path.into(), sender.clone());
            state.notify_lsp_open(doc, &w);
            in_project(&mut state, doc, Some(project.into()), &w);
            let root: Root = Some(expected.into());
            assert_eq!(state.docs[doc].lsp_root, root, "{path}");
            state.apply(Action::LspServerLost { language: Language::TypeScript, root: root.clone(), reopen: true }, &w);
            assert_eq!(state.docs[doc].lsp_root, root, "{path} after a crash");
        }
    }

    /// A loose file is rooted at its own folder — but never at `$HOME`, never
    /// at `/`, and never at a folder *above* one the sidebar is showing. Each
    /// of those is a "project" a language server would read through looking
    /// for a manifest that is not there, which is the home-folder scenario
    /// this whole change is about.
    #[test]
    fn a_root_is_never_guessed_to_be_somewhere_nobody_chose() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let home = paths::home().unwrap_or_else(|| "/root".into());

        // Straight under home: no root at all rather than home itself.
        assert_eq!(state.folder_for(&home.join("notes.rs")), None);
        // And the root of the disk, for the same reason.
        assert_eq!(state.folder_for(Path::new("/passwd.rs")), None);
        assert!(!worth_showing(&home));
        assert!(!worth_showing(Path::new("/")));
        assert!(worth_showing(&home.join("code")));

        // A folder above one on show is where somebody keeps their projects,
        // not the project of a file sitting in it.
        state.apply(shown_root(PathBuf::from("/work/editor")), &w);
        assert_eq!(state.folder_for(Path::new("/work/loose.rs")), None);
        // The folder itself still answers for what is inside it.
        assert_eq!(
            state.folder_for(Path::new("/work/editor/src/main.rs")),
            Some(PathBuf::from("/work/editor"))
        );
    }

    /// A command picked by its name is about the rows picked in the sidebar when
    /// that is where the user was, and about the open file when it is not.
    #[test]
    fn a_command_by_name_is_about_the_side_the_user_was_on() {
        use crate::keymap::Command;
        let (w, _rx) = Workers::new();
        let root = PathBuf::from("/p");
        let (open, picked) = (root.join("open.rs"), root.join("picked.rs"));
        let mut state = AppState::default();
        state.apply(shown_root(root.clone()), &w);
        let doc = state.docs.insert(Document::new(Some(open.clone()), Rope::from_str("one\n")));
        state.open_doc_tab(doc);
        let copied = |state: &mut AppState, command: Command| {
            state.apply(Action::OpenPalette(palette::Kind::Command), &w);
            let at = state.win().palette.as_ref().unwrap().rows().iter().position(|row| matches!(&row.value, palette::Value::Command(c) if *c == command)).unwrap();
            state.clipboard.clear();
            state.apply(Action::AcceptPalette(Some(at)), &w);
            assert_eq!(state.win().last_command, Some(command));
            state.clipboard.iter().find_map(|job| match job {
                ClipboardJob::Text(text) => Some(text.clone()),
                _ => None,
            })
        };
        let path = |path: &std::path::Path| Some(path.display().to_string());
        assert_eq!(copied(&mut state, Command::CopyPath), path(&open));

        state.apply(Action::SelectPath { root: Some(root), path: picked.clone(), mode: SelectMode::Replace }, &w);
        assert_eq!(copied(&mut state, Command::CopyPath), path(&picked));
        // What a button of the status line runs is about the file it is about.
        state.clipboard.clear();
        state.apply(Action::RunCommand(Command::CopyPath), &w);
        assert!(state.clipboard.iter().any(|job| matches!(job, ClipboardJob::Text(text) if *text == open.display().to_string())));

        state.apply(Action::FocusPane(Pane::Editor), &w);
        assert_eq!(copied(&mut state, Command::CopyPath), path(&open));
        // In the sidebar with nothing picked there, the open file is meant.
        state.tree_mut().set_selection(Vec::new());
        state.apply(Action::FocusPane(Pane::Sidebar), &w);
        state.tree_mut().set_selection(Vec::new());
        assert_eq!(copied(&mut state, Command::CopyPath), path(&open));
    }

    #[test]
    fn a_comparison_asks_for_the_side_that_is_missing() {
        use crate::keymap::command::{Command, Target};
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let asks = |state: &mut AppState, paths: Vec<PathBuf>| {
            let asked = dialogs_asked().load(std::sync::atomic::Ordering::Relaxed);
            state.apply(Action::CompareWith(paths), &w);
            dialogs_asked().load(std::sync::atomic::Ordering::Relaxed) > asked
        };
        assert!(asks(&mut state, Vec::new()));
        assert!(asks(&mut state, vec!["/p/a".into()]));
        state.apply(Action::CompareWith(vec!["/p/a".into(), "/p/b".into()]), &w);
        let ran = std::iter::from_fn(|| rx.recv_timeout(std::time::Duration::from_secs(10)).ok())
            .find_map(|action| match action {
                Action::GitRunIn { op, paths, .. } => Some((op, paths.len())),
                _ => None,
            });
        assert_eq!(ran, Some((crate::git::Op::Compare, 2)));
        let picked = Target::Paths(vec!["/p/a".into()]);
        assert!(matches!(Command::CompareWith.to_action_for(&state, &picked), Some(Action::CompareWith(paths)) if paths.len() == 1));
        assert!(matches!(Command::CompareWith.to_action(&state), Some(Action::CompareWith(paths)) if paths.is_empty()));
    }

    /// What is on the disk is what is compared, and it is said when that is not
    /// all there is.
    #[test]
    fn a_comparison_says_that_it_leaves_unsaved_text_out() {
        let (w, _rx) = Workers::new();
        let root = crate::testing::temp_path("compare-unsaved");
        std::fs::create_dir_all(&root).unwrap();
        let paths = vec![root.join("a"), root.join("b")];
        for path in &paths {
            std::fs::write(path, "one\n").unwrap();
        }
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(Some(paths[0].clone()), Rope::from_str("one\n")));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        let compare = |state: &mut AppState| {
            let repos = crate::git::places(&crate::git::Op::Compare, &paths);
            state.git_run_in(crate::git::Op::Compare, paths.clone(), repos, false, None, &w);
            state.win().status.contains("as it was saved")
        };
        assert!(!compare(&mut state));
        state.apply(Action::Edit { tab, op: EditOp::Insert("x".into()) }, &w);
        assert!(compare(&mut state));
    }

    /// A clone goes where it was pointed at, and asks when it was not: first
    /// for the address, and then for the folder.
    #[test]
    fn a_clone_asks_where_unless_a_folder_was_pointed_at() {
        use crate::keymap::command::{Command, Target};
        use crate::git::Op;
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(Some("/p/open.rs".into()), Rope::from_str("one\n")));
        state.open_doc_tab(doc);
        let clone = Command::Git(Op::Clone(String::new()));
        let into = |action: Option<Action>| match action {
            Some(Action::GitRun { paths, .. }) => paths,
            _ => panic!("not a git run"),
        };
        assert_eq!(into(clone.to_action_for(&state, &Target::Paths(vec!["/p/sub".into()]))), [PathBuf::from("/p/sub")]);
        let action = clone.to_action(&state).unwrap();
        assert!(into(clone.to_action(&state)).is_empty());

        state.apply(action, &w);
        assert!(matches!(state.win().palette.as_ref().map(|p| &p.kind), Some(palette::Kind::GitText { .. })));
        state.apply(Action::SetPaletteQuery("https://example.test/a.git".into()), &w);
        let asked = dialogs_asked().load(std::sync::atomic::Ordering::Relaxed);
        state.apply(Action::AcceptPalette(None), &w);
        assert!(dialogs_asked().load(std::sync::atomic::Ordering::Relaxed) > asked);
        assert!(state.win().palette.is_none() && state.git_jobs.is_empty());
    }

    /// Git's own rename asks with the dialog the sidebar's does, and not a field.
    #[test]
    fn renaming_with_git_asks_the_desktop() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let run = |state: &mut AppState, rel: Vec<String>| {
            let repo = crate::git::Repo { root: "/repo".into(), rel };
            state.git_run_in(crate::git::Op::Move(String::new()), vec!["/repo/a".into()], vec![repo], false, None, &w);
            assert!(state.win().palette.is_none());
        };
        let asked = dialogs_asked().load(std::sync::atomic::Ordering::Relaxed);
        run(&mut state, vec!["a".into()]);
        assert!(dialogs_asked().load(std::sync::atomic::Ordering::Relaxed) > asked);
        run(&mut state, Vec::new());
        assert!(state.win().status.contains("the repository itself"));
    }

    /// Nowhere to search is a question, not a refusal: the folder picker goes
    /// up, and the search runs once a folder lands. The held action travels
    /// with the dialog, so a cancelled pick leaves nothing behind to fire.
    #[test]
    fn a_search_with_no_folder_asks_which_folder() {
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        assert!(state.folders().is_empty());
        state.apply(Action::StartSearch { scopes: Vec::new() }, &w);
        let view = state.active_tab_id().expect("the search opened a tab");
        state.apply(
            Action::SetShelfQuery {
                view,
                text: "needle".into(),
            },
            &w,
        );
        let asked = dialogs_asked().load(std::sync::atomic::Ordering::Relaxed);
        state.apply(Action::RunShelf { view }, &w);
        assert!(
            !state.win().status.contains("open a folder"),
            "the status line is not where an answer to this lives"
        );
        // The dialog was asked for — and, because this is a test, never
        // opened: `ask_the_desktop` counts it instead of putting a folder
        // picker over whoever is running the tests. Relaxed and only ever
        // compared as "more than before", since the suite is threaded and
        // another test may ask for one in between.
        assert!(dialogs_asked().load(std::sync::atomic::Ordering::Relaxed) > asked);
        // Nothing was searched, and nothing was queued at the fs worker: the
        // question is out with the dialog. The row says so too — it is not
        // drawn as running.
        assert!(!state.shelves.get(&view).expect("the shelf is up").busy);
        drop(rx);
    }

    /// Where a save goes when nothing else says: the folder right-clicked,
    /// then where the last dialog was, then the top of the sidebar, then a
    /// folder of ours that survives a reboot.
    #[test]
    fn a_save_with_nowhere_to_go_lands_in_our_own_folder() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        // Nothing open at all.
        assert_eq!(state.cwd(), crate::user::scratch_dir());

        // A folder on show answers before ours does.
        state.apply(shown_root(PathBuf::from("/p")), &w);
        assert_eq!(state.cwd(), Some(PathBuf::from("/p")));

        // And where the last dialog was answers before that: it is where the
        // user last put something.
        state.win_mut().last_dir = Some(PathBuf::from("/p/src"));
        assert_eq!(state.cwd(), Some(PathBuf::from("/p/src")));
    }

    /// A tab dragged out of its window goes to the window it was dropped on —
    /// the same view, carets and scroll and all — and nothing at all happens
    /// until some window says it has the pointer.
    #[test]
    fn a_dropped_tab_goes_to_the_window_that_has_the_pointer() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        state.apply(Action::NewFile, &w);
        let first = state.win().id;
        let moving = state.win().tabs[1].id;
        state.apply(Action::NewWindow, &w);
        let second = state.win().id;
        state.apply(Action::FocusWindow(first), &w);

        state.apply(Action::DropTab(1), &w);
        assert_eq!(
            state.win().tabs.len(),
            2,
            "a drop moves nothing until a window claims it"
        );

        state.apply(Action::TakeDropped(second), &w);
        assert_eq!(state.win_by(first).unwrap().tabs.len(), 1);
        assert_eq!(state.win_by(second).unwrap().tabs.len(), 1);
        assert_eq!(state.win_by(second).unwrap().tabs[0].id, moving);
        assert!(
            state.views.contains_key(&moving),
            "the same view moved, it was not rebuilt"
        );
    }

    /// Dropped back over the window it came from, it stays where it was.
    #[test]
    fn a_tab_dropped_back_home_does_not_move() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        state.apply(Action::NewFile, &w);
        let first = state.win().id;
        state.apply(Action::DropTab(1), &w);
        state.apply(Action::TakeDropped(first), &w);
        assert_eq!(state.windows().len(), 1);
        assert_eq!(state.win().tabs.len(), 2);
    }

    /// Dropped where no window is, it becomes one.
    #[test]
    fn a_tab_dropped_on_nothing_becomes_a_window() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        state.apply(Action::NewFile, &w);
        let moving = state.win().tabs[1].id;
        state.apply(Action::DropTab(1), &w);
        state.apply(Action::DropGaveUp { at_top: false }, &w);
        assert_eq!(state.windows().len(), 2);
        assert_eq!(state.windows()[0].tabs.len(), 1);
        assert_eq!(state.windows()[1].tabs[0].id, moving);
    }

    /// The window a drop opens is the size of the one it came from, and
    /// maximized only at the top of the screen — said by the display server, or
    /// read off where the pointer was.
    #[test]
    fn a_drop_opens_a_window_shaped_like_the_one_it_left() {
        use crate::user::session::Geometry;
        let (w, _rx) = Workers::new();
        let from = Geometry { x: 30.0, y: 40.0, w: 1234.0, h: 777.0, maximized: true, desktop: None };
        for (at_top, pointer, maximized) in [
            (false, None, false),
            (true, None, true),
            (false, Some(egui::pos2(500.0, 0.0)), true),
            (false, Some(egui::pos2(500.0, 300.0)), false),
        ] {
            for drop in [Action::DropTab(1), Action::DropPaths(vec!["/dropped".into()])] {
                let mut state = AppState::default();
                state.apply(Action::NewFile, &w);
                state.apply(Action::NewFile, &w);
                let first = state.win().id;
                state.apply(Action::WindowGeometry(first, from), &w);
                state.apply(Action::Carrying(Some(Carried { from: first, at: pointer })), &w);
                state.apply(drop, &w);
                state.apply(Action::Carrying(None), &w);
                state.apply(Action::DropGaveUp { at_top }, &w);
                let [old, new] = state.windows() else { panic!("no window was opened") };
                assert_eq!(new.placed, Some(Geometry { maximized, ..from }));
                assert!(new.dropped && !old.dropped);
                assert_eq!((old.geometry, old.placed), (from, None), "the one it left is untouched");
            }
        }
    }

    /// A tab in the air lights up the window it is over, and only that one:
    /// never the window it came from, which is drawing it under the pointer
    /// already, and — where the desktop does say where windows are — never a
    /// window the pointer is not over.
    #[test]
    fn a_carried_tab_lights_up_the_window_it_is_over() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        state.apply(Action::NewFile, &w);
        let first = state.win().id;
        state.apply(Action::NewWindow, &w);
        let second = state.win().id;

        let here = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(100.0, 100.0));
        assert!(!state.carrying_here(Some(here)), "nothing is being carried");

        // Out of the first window, over a point inside the second.
        state.apply(
            Action::Carrying(Some(Carried { from: first, at: Some(egui::pos2(50.0, 50.0)) })),
            &w,
        );
        assert!(state.carrying_here(Some(here)));
        assert!(
            !state.carrying_here(Some(here.translate(egui::vec2(200.0, 0.0)))),
            "a window the pointer is not over says nothing"
        );
        state.apply(Action::FocusWindow(first), &w);
        assert!(
            !state.carrying_here(Some(here)),
            "and never the window it is leaving"
        );

        // Wayland: nobody knows where any window is, so every window but that
        // one says it will take it.
        state.apply(Action::FocusWindow(second), &w);
        state.apply(Action::Carrying(Some(Carried { from: first, at: None })), &w);
        assert!(state.carrying_here(None));

        state.apply(Action::Carrying(None), &w);
        assert!(!state.carrying_here(None), "and it goes out when let go of");
    }

    /// Rows dragged out of one window's tree and let go over another: the
    /// folder joins that window's sidebar, the file is opened there, and the
    /// window they came from is left exactly as it was — a drag is a way of
    /// showing something somewhere else, not of moving it.
    #[test]
    fn dropped_rows_land_in_the_window_they_were_dropped_on() {
        let dir = crate::testing::temp_root().join(format!("te-droprows-{}", std::process::id()));
        let _ = crate::workers::delete::dir_all(&dir);
        std::fs::create_dir_all(dir.join("inside")).unwrap();
        std::fs::write(dir.join("one.txt"), "one\n").unwrap();
        let dir = crate::disk::real(&dir).unwrap();

        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let first = state.win().id;
        state.win_mut().tree.add_root(dir.clone(), true);

        state.win_mut().tree.expand(&crate::state::filetree::Place::root(dir.clone()));
        state.apply(Action::NewWindow, &w);
        let second = state.win().id;
        state.apply(Action::FocusWindow(first), &w);

        state.apply(
            Action::DropPaths(vec![dir.join("inside"), dir.join("one.txt")]),
            &w,
        );
        assert!(state.dropped_waiting(), "nothing lands until a window claims it");
        state.apply(Action::TakeDropped(second), &w);
        // The file is claimed before it is read, and the claim remembers the
        // window that asked — which is the one it was dropped on.
        assert_eq!(
            state.opening.get(&dir.join("one.txt")).map(|w| w.as_slice()),
            Some([second].as_slice())
        );
        assert_eq!(state.should_raise, Some(second));
        // Wherever the user has gone meanwhile.
        state.apply(Action::FocusWindow(first), &w);
        pump(&mut state, &w, &rx, |state| state.opening.is_empty());
        assert_eq!(state.win_by(second).unwrap().tabs.len(), 1);

        assert_eq!(
            state.win_by(second).unwrap().tree.roots().first(),
            Some(&dir.join("inside")),
            "the folder is a root of the window it was dropped on"
        );
        assert_eq!(
            state.win_by(first).unwrap().tree.roots(),
            vec![dir.clone()],
            "and the tree it came out of is untouched"
        );
        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// Let go of where no window is, they open one — the same answer a tab
    /// dropped on the desktop gets.
    #[test]
    fn dropped_rows_with_nowhere_to_land_open_a_window() {
        let dir = crate::testing::temp_root().join(format!("te-droprows-none-{}", std::process::id()));
        let _ = crate::workers::delete::dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let dir = crate::disk::real(&dir).unwrap();

        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::DropPaths(vec![dir.clone()]), &w);
        state.apply(Action::DropGaveUp { at_top: false }, &w);
        pump(&mut state, &w, &rx, |state| state.opening.is_empty());
        assert_eq!(state.windows().len(), 2);
        assert_eq!(state.windows()[1].tree.roots(), vec![dir.clone()]);

        let _ = crate::workers::delete::dir_all(&dir);
    }

    /// The cursor's promise and the drop's answer are one question: the only
    /// tab of the only window has nowhere to go, and both say so.
    #[test]
    fn the_only_tab_of_the_only_window_cannot_leave() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        assert!(!state.tab_can_leave());
        state.apply(Action::DropTab(0), &w);
        assert!(!state.dropped_waiting(), "and the drop is refused");

        state.apply(Action::NewFile, &w);
        assert!(state.tab_can_leave(), "a second tab has somewhere to be");
    }

    /// A buffer nobody saved is part of what was open: quitting with `asd`
    /// typed into an untitled tab and starting again brings `asd` back, still
    /// unsaved. The session file is the only place that text ever was.
    #[test]
    fn an_untitled_buffer_comes_back_with_its_text() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let tab = state.win().tabs[0].id;
        state.apply(
            Action::Edit {
                tab,
                op: EditOp::Insert("asd".into()),
            },
            &w,
        );

        let session = state.session();
        assert_eq!(session.tabs.len(), 1);
        assert!(session.tabs[0].path.is_none());
        assert_eq!(session.tabs[0].text.as_ref().map(|t| t.to_string()).as_deref(), Some("asd"));
        assert_eq!(session.active, Some(0));
        // And nothing else: an untitled buffer is its text and nowhere else.
        assert!(session.tabs[0].git.is_none());

        let mut back = AppState::default();
        back.apply(Action::RestoreSession(Box::new(session)), &w);
        let tab = back.win().tabs[0].id;
        let doc = back.doc_of(tab).unwrap();
        assert_eq!(doc.text.to_string(), "asd");
        assert!(doc.is_dirty(), "it was never saved, and still is not");
    }

    /// One of the editor's own files changing re-reads *that* file. It used to
    /// re-read the lot, so ignoring a word — which rewrites
    /// `language-tool.json` — pulled `settings.json` back off disk over
    /// preferences the user had changed with a chord, and their zoom silently
    /// went back to what it was when the editor started.
    #[test]
    fn re_reading_one_of_our_files_leaves_the_others_alone() {
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::SetZoom(1.6), &w);
        state.apply(Action::ToggleWordWrap, &w);
        let wrapped = state.settings().word_wrap;

        state.reload_user_file(crate::user::UserFile::LanguageTool, &w);
        state.reload_user_file(crate::user::UserFile::Keymap, &w);
        state.reload_user_file(crate::user::UserFile::Menus, &w);
        state.reload_user_file(crate::user::UserFile::Folders, &w);
        state.reload_user_file(crate::user::UserFile::Theme, &w);
        read_user_files(&mut state, &w, &rx);

        assert_eq!(state.settings().zoom, 1.6, "none of those files is where the zoom lives");
        assert_eq!(state.settings().word_wrap, wrapped);
    }

    /// A definition of the user's that is changed, taken away or renamed is read
    /// again without a restart, and those that change during a read are one more.
    #[test]
    fn a_definition_of_the_users_is_read_again_when_it_changes() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let Some(dir) = crate::syntax::sublime::user_syntaxes_dir() else { return };
        let (mine, nested) = (dir.join("mine.sublime-syntax"), dir.join("Pack/Comments.tmPreferences"));
        let listed = || Action::SyntaxesListed { names: Vec::new(), identity: None, warnings: Vec::new() };
        // Marks nothing was read with, or a change is taken for our own write.
        let mut marks = 1..;
        let mut mark = || marks.next();
        for action in [
            Action::FileDiffers { path: mine.clone(), disk: mark() },
            Action::FileGone { path: nested.clone() },
            Action::PathMoved { from: mine.clone(), to: dir.join("mine.off") },
        ] {
            state.apply(action, &w);
            assert!(state.syntaxes_due);
            state.sync_syntaxes(&w);
            assert!(state.syntaxes_loading && !state.syntaxes_due);

            state.apply(Action::FileDiffers { path: mine.clone(), disk: mark() }, &w);
            state.apply(Action::FileDiffers { path: nested.clone(), disk: mark() }, &w);
            state.sync_syntaxes(&w);
            assert!(state.syntaxes_due, "one read at a time");
            state.apply(listed(), &w);
            state.sync_syntaxes(&w);
            assert!(state.syntaxes_loading && !state.syntaxes_due);
            state.apply(listed(), &w);
        }
        state.apply(Action::FileDiffers { path: dir.join("README.md"), disk: mark() }, &w);
        assert!(!state.syntaxes_due, "a note is no definition");
    }

    /// With one of our files gone, one of its name in a folder is looked at,
    /// though it was read before; what else was read of the folder is not.
    #[test]
    fn a_copy_in_a_folder_is_read_once_the_file_is_gone() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let Some(dir) = crate::user::dir() else { return };
        let [usual, copy, other] = ["settings/editor.json", "settings/mine/editor.json", "settings/git.json"].map(|name| dir.join(name));
        state.user_marks.extend([&usual, &copy, &other].map(|path| (path.clone(), 1)));
        state.apply(Action::FileGone { path: usual.clone() }, &w);
        assert_eq!(state.user_marks.keys().collect::<Vec<_>>(), [&other]);
        assert!(state.user_folders.moved.contains(&dir.join("settings")));

        state.user_folders.moved.clear();
        state.apply(Action::PathMoved { from: dir.join("settings/off.json"), to: usual }, &w);
        assert!(state.user_folders.moved.contains(&dir.join("settings")), "one that gets the name");
    }

    /// The user folder is followed to the bottom, however the disk is: a folder
    /// of definitions that comes, goes or changes deep down is read again.
    #[test]
    fn a_folder_of_syntaxes_is_followed_to_the_bottom() {
        for how in EITHER {
            let mut shown = ShownFolder::followed(how, "user-folders", &["syntaxes/Old/Deep", "color-schemes"]);
            let elsewhere = ShownFolder::followed(how, "user-folders-elsewhere", &["Pack/Inner/Deepest"]).root;
            // Only for being the user's: the sidebar shows none of it.
            shown.state.apply(Action::RemoveTreeRoot(shown.root.clone()), &shown.w);
            shown.state.user_folders.root = Some(shown.root.clone());
            shown.state.sync_user_watches(&shown.w);
            let is_watched = |shown: &ShownFolder, dir: &str| shown.state.watching[&WatchScope::User].0.contains(&shown.root.join(dir));
            shown.until("found", |shown| is_watched(shown, "syntaxes/Old/Deep"));
            shown.settle();
            assert!(!shown.state.syntaxes_due, "{how:?}: read at the start already");

            let syntaxes = shown.root.join("syntaxes");
            shown.state.scheme_wanted = None;
            // A font that nothing answered to may be there now.
            let wanted = crate::workers::fonts::Wanted { font: "Mine.ttf".into(), ..Default::default() };
            shown.state.font_faces = Some((wanted, Default::default()));
            std::fs::create_dir_all(shown.root.join("fonts/mono")).unwrap();
            shown.until("the font asked for again", |shown| shown.state.font_faces.is_none());
            std::fs::create_dir_all(shown.root.join("color-schemes/dark/deep")).unwrap();
            shown.until("the scheme read again", |shown| shown.state.scheme_wanted.is_some());
            shown.until("watched", |shown| is_watched(shown, "color-schemes/dark/deep"));
            shown.settle();
            assert!(!shown.state.syntaxes_due, "{how:?}: no syntax moved");

            // What customizes a scheme, written and then deleted.
            let custom = shown.root.join("color-schemes/dark/Mine.sublime-color-scheme");
            shown.state.scheme_wanted = None;
            std::fs::write(&custom, "{}").unwrap();
            shown.until("read with it", |shown| shown.state.scheme_wanted.is_some());
            shown.settle();
            shown.state.scheme_wanted = None;
            crate::workers::delete::file(&custom).unwrap();
            shown.until("read without it", |shown| shown.state.scheme_wanted.is_some());
            shown.settle();

            crate::testing::rename(&elsewhere.join("Pack"), &syntaxes.join("Pack")).unwrap();
            shown.until("read again for a folder", |shown| shown.state.syntaxes_due);
            assert!(is_watched(&shown, "syntaxes/Pack/Inner/Deepest"), "{how:?}");

            shown.state.syntaxes_due = false;
            shown.settle();
            crate::workers::delete::dir_all(&syntaxes.join("Pack")).unwrap();
            shown.until("read again without it", |shown| shown.state.syntaxes_due);
            assert!(!is_watched(&shown, "syntaxes/Pack/Inner"), "{how:?}");

            shown.state.syntaxes_due = false;
            shown.settle();
            std::fs::create_dir_all(syntaxes.join(".git/objects")).unwrap();
            std::fs::create_dir_all(syntaxes.join("Old/Deep/New")).unwrap();
            shown.until("watched", |shown| is_watched(shown, "syntaxes/Old/Deep/New"));
            assert!(!is_watched(&shown, "syntaxes/.git"), "{how:?}: a hidden one");
        }
    }

    /// A file read off the UI thread is put on when it lands, unless the user
    /// moved what it replaces meanwhile — theirs is the newer answer, and is
    /// on its way to the file — or the file changed again, which is read once
    /// more rather than queued.
    /// "Reload Settings" reads every file off the UI thread and says what came
    /// of it once the last is in — or what the asker wanted said instead.
    #[test]
    fn a_whole_reload_speaks_once_it_is_all_in() {
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::ReloadSettings, &w);
        assert!(!state.user_reads.is_empty(), "read off this thread");
        read_user_files(&mut state, &w, &rx);
        assert!(state.win().status.starts_with("settings: "), "{}", state.win().status);

        state.apply(Action::DefaultsRestored(PathBuf::from("user")), &w);
        read_user_files(&mut state, &w, &rx);
        assert_eq!(state.win().status, "restored defaults in user");
    }

    #[test]
    fn a_read_that_lands_after_the_user_moved_on_is_not_put_on() {
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        state.reload_user_file(crate::user::UserFile::Theme, &w);
        let mut dragged = state.theme.metrics.clone();
        dragged.sidebar_width += 40.0;
        state.theme.metrics = dragged.clone();
        read_user_files(&mut state, &w, &rx);
        assert!(state.theme.metrics == dragged, "the drag is newer than the read");

        let theme = state.theme_rev;
        state.reload_user_file(crate::user::UserFile::Colors(Shade::Dark), &w);
        state.reload_user_file(crate::user::UserFile::Colors(Shade::Dark), &w);
        state.reload_user_file(crate::user::UserFile::Colors(Shade::Dark), &w);
        assert_eq!(state.user_reads.len(), 1, "one read out per file");
        read_user_files(&mut state, &w, &rx);
        assert_eq!(state.theme_rev, theme + 1, "the changes meanwhile are one more read, put on once");
    }

    /// The three files that say how things look are three answers, and reading
    /// one of them must not cost the others.
    ///
    /// `theme.json` is the geometry, `colors.json` is the interface's colours,
    /// and a `.tmTheme` is what *code* is coloured with. They used to be one
    /// reload: touching a padding number re-parsed the scheme and ran its
    /// selectors over every window of highlights in every open document. The
    /// revisions are what the derived values are keyed on, so they are what
    /// says whether that happened.
    #[test]
    fn the_geometry_the_interface_and_the_scheme_are_three_reads() {
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        // A first read of the settings is where all three are first read.
        state.apply(Action::ReloadSettings, &w);
        read_user_files(&mut state, &w, &rx);
        let scheme = state.scheme_rev;
        let theme = state.theme_rev;

        state.reload_user_file(crate::user::UserFile::Theme, &w);
        read_user_files(&mut state, &w, &rx);
        assert_eq!(state.scheme_rev, scheme, "geometry is not news about the scheme");
        assert!(state.theme_rev > theme, "and the interface is laid out again");

        let theme = state.theme_rev;
        state.reload_user_file(crate::user::UserFile::Colors(Shade::Dark), &w);
        read_user_files(&mut state, &w, &rx);
        assert_eq!(state.scheme_rev, scheme, "nor is the colour of the status line");
        assert!(state.theme_rev > theme, "which the interface is drawn in");

        let theme = state.theme_rev;
        state.reload_user_file(crate::user::UserFile::ColorScheme, &w);
        read_user_files(&mut state, &w, &rx);
        assert!(state.scheme_rev > scheme, "the scheme is the one read that re-colours");
        assert_eq!(state.theme_rev, theme, "and it says nothing about the window");
    }

    /// Reading `settings.json` re-reads the scheme only when it names a
    /// different one. Every read used to, which meant a `.tmTheme` parsed and
    /// every document re-coloured because the user changed their font size.
    #[test]
    fn a_settings_read_only_touches_the_scheme_when_it_moved() {
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::ReloadSettings, &w);
        read_user_files(&mut state, &w, &rx);
        let scheme = state.scheme_rev;

        let mut same = state.settings().clone();
        same.font_size += 1.0;
        state.apply_settings(same);
        read_user_files(&mut state, &w, &rx);
        assert_eq!(state.scheme_rev, scheme, "the same scheme is the same scheme");

        let mut other = state.settings().clone();
        other.color_scheme = "base16-ocean.dark".to_string();
        state.apply_settings(other);
        read_user_files(&mut state, &w, &rx);
        assert!(state.scheme_rev > scheme, "a different one is read");
    }

    /// A buffer behind other tabs is not coloured. Ten files restored used to
    /// be ten passes through the colourer — one window of each, into a map
    /// nobody was looking at — ahead of the one tab that was actually on
    /// screen, because every file asked for colours the moment it was read.
    ///
    /// What is *shown* asks. Everything else keeps its `dirty` and asks
    /// on the first frame it is drawn.
    #[test]
    fn a_document_nobody_is_showing_asks_for_no_colours() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let hidden = state.view(state.active_tab_id().unwrap()).unwrap().doc;
        state.apply(Action::NewFile, &w);
        let shown = state.view(state.active_tab_id().unwrap()).unwrap().doc;
        assert_ne!(hidden, shown);
        for doc in [hidden, shown] {
            state.docs.get_mut(doc).unwrap().highlights.inflight = false;
        }

        // Something that asks for every document at once: the checker's scopes
        // are part of the map, so turning it on invalidates the lot.
        let mut config = (*state.language_tool).clone();
        config.enabled = !config.enabled;
        state.set_language_tool(config, &w);

        assert!(
            state.docs.get(shown).unwrap().highlights.inflight,
            "the tab on screen is coloured"
        );
        assert!(
            !state.docs.get(hidden).unwrap().highlights.inflight,
            "the one behind it is not, until something draws it"
        );
        assert_eq!(
            state.docs.get(hidden).unwrap().dirty.from,
            0,
            "and what it would have asked for is still owed, not spent"
        );
    }

    /// A window part way through a restore shows the tab the session named, not
    /// whichever file happened to land last.
    ///
    /// Each restored tab arrives active — that is how they end up in order —
    /// so "the active tab" would call every one of ten files the front of the
    /// window for the instant it was read, which is the thing not colouring
    /// hidden buffers exists to stop. While `pending_active` names a tab, that
    /// is what this window is going to be looking at.
    #[test]
    fn a_restore_colours_the_tab_it_is_going_to_show() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let first = state.view(state.active_tab_id().unwrap()).unwrap().doc;

        // The session said "tab 2", and only one tab has arrived: this window
        // is showing nothing it will still be showing when the reads land.
        state.win_mut().pending_active = Some(2);
        assert!(
            !state.shown().contains_key(&first),
            "a tab on its way past is not the one being restored"
        );

        // The tab it named is here.
        state.apply(Action::NewFile, &w);
        state.apply(Action::NewFile, &w);
        let third = state.view(state.win().tabs[2].id).unwrap().doc;
        assert_eq!(
            state.shown().get(&third),
            Some(&crate::workers::highlight::Priority::Front),
            "the tab the session asked for is the one being waited on"
        );
    }

    /// Turning the prose checker back on asks for the colours again.
    ///
    /// The prose runs are part of the highlight map, so switching the checker
    /// off and on changes what the colourer is looking for and every map in
    /// hand is marked stale. The request has to be made here: the editor widget
    /// asks for a stale map too, but only for a view that is being drawn and
    /// only once it *is* drawn, and the tab this happened over may be showing
    /// text it has no complaint about yet. Asking here is what makes the report
    /// appear without the user scrolling somewhere new or typing first.
    #[test]
    fn turning_the_prose_checker_on_asks_for_the_colours_again() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;

        let mut config = (*state.language_tool).clone();
        config.enabled = false;
        // `set_language_tool` rather than the command, which would also write
        // the user's `language-tool.json` — the file is not what is under test.
        state.set_language_tool(config.clone(), &w);
        // Whatever the new document already asked for is not the answer here.
        state.docs.get_mut(doc).unwrap().highlights.inflight = false;

        config.enabled = true;
        state.set_language_tool(config, &w);
        assert!(
            state.docs.get(doc).unwrap().highlights.inflight,
            "a pass is on its way, so the prose runs it carries can be checked"
        );
    }

    /// The session's "this tab was showing" is spent on the restore and never
    /// again. It used to sit there unconsumed when every restored tab was
    /// synchronous, and then fire on the *next* file the user opened — which
    /// looked like double-clicking a file in the tree and having the tab open
    /// without the keyboard, because the blank tab had taken it back.
    #[test]
    fn the_restored_active_tab_does_not_steal_a_later_open() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let session = state.session();
        assert_eq!(session.active, Some(0));

        let mut back = AppState::default();
        back.apply(Action::RestoreSession(Box::new(session)), &w);
        assert_eq!(back.win().active_tab, Some(0));
        assert_eq!(back.win().pending_active, None, "spent on the restore");

        let path = crate::disk::real(crate::testing::temp_root())
            .unwrap()
            .join("pending-active-test.rs");
        back.apply(Action::OpenPath(path.clone()), &w);
        back.apply(Action::FileLoaded { path, text: "hello\n".into(), disk: None }, &w);
        assert_eq!(back.win().tabs.len(), 2);
        assert_eq!(
            back.win().active_tab,
            Some(1),
            "the file the user just opened is the one that has the keyboard"
        );
    }

    /// The same for a file with unsaved changes in it: the tab comes back as
    /// what was typed, not as what the file on disk still says, and it is not
    /// read from disk at all.
    #[test]
    fn a_modified_file_comes_back_modified() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let path = crate::disk::real(crate::testing::temp_root())
            .unwrap()
            .join("session-unsaved-test.rs");
        state.apply(
            Action::FileLoaded {
                path: path.clone(),
                text: "on disk\n".into(),
                disk: None,
            },
            &w,
        );
        let tab = state.win().tabs[0].id;
        state.apply(
            Action::Edit {
                tab,
                op: EditOp::Insert("asd".into()),
            },
            &w,
        );

        let session = state.session();
        assert_eq!(session.tabs[0].path.as_deref(), Some(path.as_path()));
        assert_eq!(session.tabs[0].text.as_ref().map(|t| t.to_string()).as_deref(), Some("asdon disk\n"));

        let mut back = AppState::default();
        back.apply(Action::RestoreSession(Box::new(session)), &w);
        // Claimed like any other open — and then answered from the session
        // rather than from the disk.
        back.apply(
            Action::PathFound {
                asked: path.clone(),
                path: path.clone(),
                folder: false,
                elsewhere: false,
            },
            &w,
        );
        let tab = back.win().tabs[0].id;
        let doc = back.doc_of(tab).unwrap();
        assert_eq!(doc.text.to_string(), "asdon disk\n");
        assert!(doc.is_dirty());
    }

    /// A tab that is exactly its file carries no text: the file is where it
    /// lives, and reading it is fresher than a copy taken on the way out.
    #[test]
    fn an_unmodified_file_is_only_a_path() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let path = crate::disk::real(crate::testing::temp_root())
            .unwrap()
            .join("session-saved-test.rs");
        state.apply(
            Action::FileLoaded {
                path: path.clone(),
                text: "on disk\n".into(),
                disk: None,
            },
            &w,
        );
        let session = state.session();
        assert_eq!(session.tabs[0].path.as_deref(), Some(path.as_path()));
        assert_eq!(session.tabs[0].text, None);
    }

    /// A second view onto the same rope holds the changes, so closing one of
    /// them loses nothing and asks nothing.
    #[test]
    fn closing_one_of_two_views_asks_nothing() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let first = state.win().tabs[0].id;
        state.apply(
            Action::Edit {
                tab: first,
                op: EditOp::Insert("asd".into()),
            },
            &w,
        );
        state.apply(Action::CloneTab(0), &w);
        assert_eq!(state.win().tabs.len(), 2);
        state.apply(Action::CloseTab(1), &w);
        assert_eq!(state.win().tabs.len(), 1);
        assert!(!state.should_quit);
    }

    /// One press per occurrence, and the carets already there survive it.
    fn occur(text: &str, carets: &[(usize, usize)], mode: Occurrence) -> Vec<(usize, usize)> {
        let rope = Rope::from_str(text);
        let mut view = EditorView::new(crate::state::document::DocId::default());
        view.set_carets(
            carets
                .iter()
                .enumerate()
                .map(|(index, &(anchor, cursor))| Caret {
                    anchor,
                    cursor,
                    goal_col: None,
                    primary: index == 0,
                })
                .collect(),
        );
        let seps = crate::user::settings::DEFAULT_WORD_SEPARATORS;
        let found = occurrences(&rope, &view, mode, seps).unwrap();
        view.gather(found.0, found.1);
        view.carets().iter().map(|c| c.range()).collect()
    }

    /// The first press has nothing to look for yet: it takes the word under the
    /// caret. The second is the one that starts finding the others.
    #[test]
    fn the_first_press_selects_a_word_and_the_next_finds_another() {
        let text = "foo bar foo";
        assert_eq!(occur(text, &[(1, 1)], Occurrence::Next), vec![(0, 3)]);
        assert_eq!(
            occur(text, &[(0, 3)], Occurrence::Next),
            vec![(0, 3), (8, 11)]
        );
    }

    /// A selection that is a whole word matches whole words: `foo` does not
    /// land inside `foobar`. One that cuts through a word matches anywhere,
    /// which is the only difference between the two ways of asking.
    #[test]
    fn a_whole_word_matches_whole_words_and_a_fragment_matches_anywhere() {
        let text = "foo foobar foo";
        assert_eq!(
            occur(text, &[(0, 3)], Occurrence::Next),
            vec![(0, 3), (11, 14)]
        );
        // "oo" inside "foo" is not word-bounded, so it finds the one in
        // "foobar" that whole-word matching skipped.
        assert_eq!(
            occur(text, &[(1, 3)], Occurrence::Next),
            vec![(1, 3), (5, 7)]
        );
        assert_eq!(
            occur(text, &[(0, 3)], Occurrence::All),
            vec![(0, 3), (11, 14)]
        );
        assert_eq!(
            occur(text, &[(1, 3)], Occurrence::All),
            vec![(1, 3), (5, 7), (12, 14)]
        );
    }

    /// Searching wraps, and an occurrence already under a caret is not found
    /// twice — a third press on a word that appears twice changes nothing.
    #[test]
    fn the_search_wraps_and_never_lands_on_a_caret_already_there() {
        let text = "foo bar foo";
        assert_eq!(
            occur(text, &[(8, 11)], Occurrence::Next),
            vec![(0, 3), (8, 11)]
        );
        assert_eq!(
            occur(text, &[(0, 3), (8, 11)], Occurrence::Next),
            vec![(0, 3), (8, 11)]
        );
    }

    /// Skipping drops the one just found and takes the next instead, leaving
    /// the earlier carets alone.
    #[test]
    fn skipping_moves_the_last_one_on() {
        let text = "foo foo foo";
        // Primary is the first listed, so this is "found 0..3, now skip it".
        assert_eq!(occur(text, &[(0, 3)], Occurrence::Skip), vec![(4, 7)]);
        assert_eq!(
            occur(text, &[(4, 7), (0, 3)], Occurrence::Skip),
            vec![(0, 3), (8, 11)]
        );
    }

    /// Every caret takes its own word when nothing is selected: the gesture is
    /// multi-caret before it has found anything.
    #[test]
    fn a_bare_press_grows_every_caret_to_its_word() {
        let text = "foo bar";
        assert_eq!(
            occur(text, &[(1, 1), (5, 5)], Occurrence::Next),
            vec![(0, 3), (4, 7)]
        );
    }

    // ---- git ---------------------------------------------------------------

    /// A repository with one commit in it, or `None` when there is no `git` on
    /// this machine to build one with.
    fn a_repository(name: &str) -> Option<PathBuf> {
        let root = crate::testing::temp_path(&format!("te-git-state-{name}"));
        std::fs::create_dir_all(&root).ok()?;
        std::fs::write(root.join("a.txt"), "one\n").ok()?;
        let git = |args: &[&str]| -> bool {
            std::process::Command::new("git")
                .args(args)
                .current_dir(&root)
                .env("GIT_CONFIG_GLOBAL", "/dev/null")
                .env("GIT_AUTHOR_NAME", "t")
                .env("GIT_AUTHOR_EMAIL", "t@e")
                .env("GIT_COMMITTER_NAME", "t")
                .env("GIT_COMMITTER_EMAIL", "t@e")
                .output()
                .map(|out| out.status.success())
                .unwrap_or(false)
        };
        if !git(&["init", "-q"]) {
            let _ = crate::workers::delete::dir_all(&root);
            return None;
        }
        // For what the editor runs, on a machine that says no name, or that
        // turns line endings into Windows' as git does there.
        for (key, value) in [("user.name", "t"), ("user.email", "t@e"), ("commit.gpgsign", "false"), ("core.autocrlf", "false")] {
            git(&["config", key, value]);
        }
        git(&["add", "a.txt"]);
        git(&["commit", "-qm", "first"]);
        Some(root)
    }

    /// Wait for every read of the user's files asked for, and for whatever
    /// scheme has been asked for, as the frame loop would, to be put on.
    fn read_user_files(state: &mut AppState, w: &Workers, rx: &crossbeam_channel::Receiver<Action>) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            state.sync_scheme(w);
            if !state.scheme_loading && state.scheme_wanted.is_none() && state.user_reads.is_empty() {
                return;
            }
            assert!(std::time::Instant::now() < deadline, "the reads never arrived");
            if let Ok(action) = rx.recv_timeout(std::time::Duration::from_millis(200)) {
                state.apply(action, w);
            }
        }
    }

    /// Drain the worker channel into the state until it says what we are
    /// waiting for, or until it has plainly not going to.
    fn pump(
        state: &mut AppState,
        w: &Workers,
        rx: &crossbeam_channel::Receiver<Action>,
        mut done: impl FnMut(&AppState) -> bool,
    ) -> bool {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        while std::time::Instant::now() < deadline {
            if done(state) {
                return true;
            }
            match rx.recv_timeout(std::time::Duration::from_millis(200)) {
                Ok(action) => {
                    state.apply(action, w);
                    // As the frame it is applied in ends.
                    state.ask_about_disk(w);
                }
                Err(_) => continue,
            }
        }
        done(state)
    }

    /// Git's version is what the tab ends on, whether what differed from it was
    /// saved or only typed, and undo brings back what was typed.
    #[test]
    fn a_git_revert_takes_what_was_not_saved_with_it() {
        let Some(root) = a_repository("revert") else {
            return;
        };
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let file = root.join("a.txt");
        for on_disk in ["one\n", "one\ntwo\n"] {
            std::fs::write(&file, on_disk).unwrap();
            let doc = state.docs.insert(Document::new(Some(file.clone()), Rope::from_str(on_disk)));
            state.open_doc_tab(doc);
            let tab = state.active_tab_id().unwrap();
            state.apply(Action::Edit { tab, op: EditOp::Insert("typed ".into()) }, &w);
            let typed = state.docs[doc].text.to_string();
            run_git(&mut state, Action::GitRun { op: crate::git::Op::Revert, paths: vec![file.clone()], confirmed: true }, &w);
            assert!(pump(&mut state, &w, &rx, |state| state.docs[doc].text == "one\n"), "{:?}", state.docs[doc].text);
            assert!(!state.docs[doc].is_dirty());
            state.apply(Action::Undo { tab }, &w);
            assert_eq!(state.docs[doc].text.to_string(), typed);
            state.docs.remove(doc);
        }
        let _ = crate::workers::delete::dir_all(&root);
    }

    /// Output to read opens a tab; asking the same question again lands back
    /// in that tab rather than stacking a second one beside it, and reloading
    /// it re-runs the command instead of looking for a file that is not there.
    #[test]
    fn git_output_is_one_tab_that_can_be_run_again() {
        let Some(root) = a_repository("status") else {
            return;
        };
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let file = root.join("a.txt");
        std::fs::write(&file, "one\ntwo\n").unwrap();

        run_git(
            &mut state,
            Action::GitRun {
                op: crate::git::Op::Status,
                paths: vec![file.clone()],
                confirmed: false,
            },
            &w,
        );
        assert!(
            pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()),
            "the run never ended"
        );
        assert_eq!(state.win().tabs.len(), 1);

        let doc = state.views[&state.win().tabs[0].id].doc;
        let text = state.docs[doc].text.to_string();
        assert!(text.starts_with("git status -- a.txt"), "{text}");
        assert!(text.contains("a.txt"), "{text}");
        // Composed, so it is never dirty and closing it asks nothing — and it
        // remembers the run, which is what makes it re-runnable.
        assert!(state.docs[doc].read_only);
        assert!(!state.docs[doc].is_dirty());
        assert!(state.docs[doc].git.is_some());
        assert_eq!(state.docs[doc].title(), "Status: a.txt");

        // The same question again is the same tab, with the new answer in it.
        std::fs::write(&file, "one\ntwo\nthree\n").unwrap();
        run_git(
            &mut state,
            Action::GitRun {
                op: crate::git::Op::Status,
                paths: vec![file.clone()],
                confirmed: false,
            },
            &w,
        );
        assert!(pump(&mut state, &w, &rx, |state| {
            state.git_jobs.is_empty() && state.win().tabs.len() == 1
        }));
        assert_eq!(state.win().tabs.len(), 1, "a second tab for the same answer");
        assert_eq!(state.views[&state.win().tabs[0].id].doc, doc, "a second buffer");

        // And reloading it asks git again rather than reading a file that is
        // not there. The document is the same one; only what it says changes.
        state.apply(Action::ReloadTab(0), &w);
        assert!(!state.git_jobs.is_empty(), "reload did not re-run the command");
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()));
        assert_eq!(state.win().tabs.len(), 1);
        assert_eq!(state.views[&state.win().tabs[0].id].doc, doc);

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// A diff is coloured as a patch, which it can only be told by name:
    /// there is no file under it for the colourer to read one off.
    #[test]
    fn a_diff_is_coloured_as_a_patch() {
        let Some(root) = a_repository("diff") else {
            return;
        };
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let file = root.join("a.txt");
        std::fs::write(&file, "one\nchanged\n").unwrap();

        run_git(
            &mut state,
            Action::GitRun {
                op: crate::git::Op::Diff { whitespace: false },
                paths: vec![file],
                confirmed: false,
            },
            &w,
        );
        // The tab is there at once; the answer arrives into it, so what is
        // waited for is the run ending rather than the tab appearing.
        assert_eq!(state.win().tabs.len(), 1);
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()));
        let doc = state.views[&state.win().tabs[0].id].doc;
        assert_eq!(state.docs[doc].syntax_choice.as_deref(), Some("Diff"));
        assert!(state.docs[doc].text.to_string().contains("+changed"));

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// What throws work away asks first, and asks once — the answer carries
    /// the operation, so pressing the button does not raise the question a
    /// second time. And a path in no repository has nothing to ask about.
    #[test]
    fn git_asks_before_it_discards_and_says_so_when_there_is_no_repository() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let outside = crate::testing::temp_root().join("te-git-not-a-repo.txt");
        std::fs::write(&outside, "x").unwrap();

        run_git(
            &mut state,
            Action::GitRun {
                op: crate::git::Op::Status,
                paths: vec![outside.clone()],
                confirmed: false,
            },
            &w,
        );
        assert!(state.win().dialog.is_none());
        assert_eq!(state.win().status, "no git repository here");
        assert!(state.git_jobs.is_empty(), "nothing was run");

        let Some(root) = a_repository("revert") else {
            let _ = crate::workers::delete::file(&outside);
            return;
        };
        run_git(
            &mut state,
            Action::GitRun {
                op: crate::git::Op::Revert,
                paths: vec![root.join("a.txt")],
                confirmed: false,
            },
            &w,
        );
        let dialog = state.win().dialog.as_ref().expect("it asked first");
        assert!(dialog.message.contains("a.txt"), "{}", dialog.message);
        assert!(state.git_jobs.is_empty(), "it ran before the answer");

        let _ = crate::workers::delete::dir_all(&root);
        let _ = crate::workers::delete::file(&outside);
    }

    /// A commit is written in a buffer, and saving it is the commit: the
    /// instructions are at the top, the message goes under them, the comments
    /// are not part of it, and the tab goes when the commit lands.
    #[test]
    fn a_commit_is_written_in_a_buffer_and_saving_it_commits() {
        let Some(root) = a_repository("message") else {
            return;
        };
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let file = root.join("a.txt");
        std::fs::write(&file, "one\ntwo\n").unwrap();

        let op = crate::git::Op::Commit {
            message: String::new(),
            add: true,
        };
        run_git(
            &mut state,
            Action::GitRun {
                op: op.clone(),
                paths: vec![file.clone()],
                confirmed: false,
            },
            &w,
        );
        assert!(state.git_jobs.is_empty(), "it committed without a message");
        assert!(state.win().palette.is_none(), "a field, not a buffer");
        assert_eq!(state.win().tabs.len(), 1);

        let tab = state.win().tabs[0].id;
        let doc = state.views[&tab].doc;
        assert!(state.docs[doc].commit.is_some());
        assert_eq!(state.docs[doc].title(), "Add & Commit: a.txt");
        // A buffer like any other — editable, no file — and the caret waiting
        // under the instructions rather than on top of them.
        assert!(!state.docs[doc].read_only);
        assert!(state.docs[doc].path.is_none());
        assert!(state.docs[doc].text.to_string().starts_with('#'));
        assert_eq!(state.views[&tab].cursor(), state.docs[doc].len_chars());
        // Closing it abandons the commit, so it does not ask to be saved.
        assert!(!state.would_lose_work(tab));
        // Nor does it come back after a restart: it is a commit half-made.
        assert!(state.session().tabs.is_empty());

        // Saving with nothing written is nothing to commit.
        state.apply(Action::Save { format: true }, &w);
        assert!(state.git_jobs.is_empty());
        assert!(state.win().status.contains("message is empty"));

        // Written, and saved: the comments are not part of it, and the tab
        // goes when the commit lands.
        state.apply(
            Action::Edit {
                tab,
                op: EditOp::Insert("Fix the thing\n\nIt was broken.\n".into()),
            },
            &w,
        );
        state.apply(Action::Save { format: true }, &w);
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.len() == 1), "the save did not commit");
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()));
        assert!(
            !state.docs.contains_key(doc),
            "the message outlived the commit it was for"
        );

        let log = std::process::Command::new("git")
            .args(["log", "-1", "--pretty=format:%B"])
            .current_dir(&root)
            .output()
            .unwrap();
        assert_eq!(
            String::from_utf8_lossy(&log.stdout).trim(),
            "Fix the thing\n\nIt was broken."
        );

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// A name in git output is a file you can open: the repository it ran in
    /// is where its names are looked for, and in a patch the line under the
    /// pointer is a line of the file the hunk is about.
    #[test]
    fn what_git_printed_points_at_the_files_it_is_about() {
        let Some(root) = a_repository("links") else {
            return;
        };
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let file = root.join("a.txt");
        std::fs::write(&file, "one\nchanged\nthree\n").unwrap();

        run_git(
            &mut state,
            Action::GitRun {
                op: crate::git::Op::Diff { whitespace: false },
                paths: vec![root.clone()],
                confirmed: false,
            },
            &w,
        );
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()));
        let tab = state.win().tabs[0].id;
        let doc = state.views[&tab].doc;
        let text = state.docs[doc].text.to_string();

        // The repository is one of the places a name in this buffer is looked
        // for — it has no folder of its own to look in.
        assert!(state.link_bases(tab).contains(&root));

        // The `+changed` line is line two of a.txt, and pointing at it says so
        // — with the file taken from the header above and the line counted
        // down from the `@@`.
        let at = text.find("+changed").expect("the patch shows the change");
        let at = state.docs[doc].text.byte_to_char(at);
        let Some(Action::RevealLocation { path, line, .. }) = state.git_place_at(tab, at) else {
            panic!("a line of a patch pointed at nothing")
        };
        assert_eq!(path, file);
        assert_eq!(line, 1, "0-based: the second line of the file");

        // The header points at the file and no line in it — and the `b/` git
        // writes in front of it is not part of the name.
        let at = text.find("+++ b/").expect("the patch names the file");
        let at = state.docs[doc].text.byte_to_char(at + 4);
        assert!(matches!(
            state.git_place_at(tab, at),
            Some(Action::OpenPath(p)) if p == file
        ));

        // The command line at the top is not a patch line, so it falls through
        // to the ordinary business of finding a name in the text.
        assert!(state.git_place_at(tab, 0).is_none());

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// The branch on the status line is the way off it: clicking it asks the
    /// repository of the file you are looking at what branches it has.
    #[test]
    fn the_branch_on_the_status_line_offers_the_others() {
        let Some(root) = a_repository("statusline") else {
            return;
        };
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let file = root.join("a.txt");
        let doc = state
            .docs
            .insert(Document::new(Some(file.clone()), Rope::from_str("one\n")));
        state.open_doc_tab(doc);

        // What the click resolves to: the command, against whatever is
        // focused — which is the file the line is about.
        state.apply(
            Action::RunCommand(crate::keymap::Command::Git(
                crate::git::Op::BranchSwitch(String::new()),
            )),
            &w,
        );
        assert!(pump(&mut state, &w, &rx, |state| state.win().palette.is_some()));
        let palette = state.win().palette.as_ref().expect("the list went up");
        let captions: Vec<&str> = palette.rows().iter().map(|r| r.caption.as_str()).collect();
        assert!(
            captions.iter().any(|c| *c == "master" || *c == "main"),
            "{captions:?}"
        );

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// The whole road a menu takes: the repository off this thread, then git, and
    /// the rows with nothing to do are greyed.
    #[test]
    fn a_menu_learns_how_its_files_stand() {
        use crate::keymap::command::{Command, Target};
        use crate::state::menu::Offer;
        let Some(root) = a_repository("menu") else { return };
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let target = Target::Paths(vec![root.join("a.txt")]);
        let offers = |state: &mut AppState, op: crate::git::Op| {
            let action = Command::Git(op).to_action_for(state, &target).unwrap();
            state.apply(Action::MenuOpened { target: target.clone(), is_about_git: true }, &w);
            assert!(pump(state, &w, &rx, |state| state.menu_wants_git(&action)));
            state.apply(Action::MenuAsksGit, &w);
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
            loop {
                let action = rx.recv_deadline(deadline).expect("git's answer");
                let is_it = matches!(action, Action::MenuStanding { .. });
                state.apply(action, &w);
                if is_it {
                    break;
                }
            }
            state.offers(&action, state.menu.as_ref())
        };
        assert_eq!(offers(&mut state, crate::git::Op::Add), Offer::NotNow, "it is as it was committed");
        assert_eq!(offers(&mut state, crate::git::Op::CommitUndo), Offer::Yes);
        std::fs::write(root.join("a.txt"), "two\n").unwrap();
        assert_eq!(offers(&mut state, crate::git::Op::Add), Offer::Yes);
        let _ = crate::workers::delete::dir_all(&root);
    }

    /// A git tab comes back after a restart as the *command* it was, run
    /// again — what it said stopped being true when the editor closed, and
    /// what it ran can say it again. A tab holding what a write said does not
    /// come back at all: running one on the way in is the last thing anybody
    /// wants.
    #[test]
    fn a_git_tab_comes_back_as_the_command_it_was() {
        let Some(root) = a_repository("session") else {
            return;
        };
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let file = root.join("a.txt");
        std::fs::write(&file, "one\ntwo\n").unwrap();

        run_git(
            &mut state,
            Action::GitRun {
                op: crate::git::Op::Status,
                paths: vec![file.clone()],
                confirmed: false,
            },
            &w,
        );
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()));
        // And a write's output beside it, which is a record rather than a
        // question: it is not written down.
        run_git(
            &mut state,
            Action::GitRun {
                op: crate::git::Op::Checkout {
                    to: "no-such-branch".into(),
                    repo: true,
                },
                paths: vec![root.clone()],
                confirmed: false,
            },
            &w,
        );
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()));
        assert_eq!(state.win().tabs.len(), 2);

        let session = state.session();
        let written: Vec<&crate::user::session::TabSession> =
            session.tabs.iter().filter(|tab| tab.git.is_some()).collect();
        assert_eq!(written.len(), 1, "a write's output was written down");
        let git = written[0].git.as_ref().unwrap();
        assert_eq!(git.op, "git_status");
        assert_eq!(git.root, root);
        assert_eq!(git.rel, vec!["a.txt"]);
        // The text is not kept: it is something the command can print again.
        assert!(written[0].text.is_none());
        assert!(written[0].path.is_none());

        // Back it comes, running rather than remembering.
        let mut back = AppState::default();
        back.restore_session(session, &w);
        assert_eq!(back.win().tabs.len(), 1);
        let doc = back.views[&back.win().tabs[0].id].doc;
        assert_eq!(back.docs[doc].title(), "Status: a.txt");
        assert!(back.docs[doc].git.is_some());
        assert!(pump(&mut back, &w, &rx, |back| back.git_jobs.is_empty()));
        assert!(back.docs[doc].text.to_string().contains("a.txt"));

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// A git tab the session brings back runs again behind the tab that was
    /// active, and its answer landing does not bring it to the front.
    #[test]
    fn a_restored_git_tab_leaves_the_active_tab_in_front() {
        let Some(root) = a_repository("session-focus") else {
            return;
        };
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let file = root.join("a.txt");
        std::fs::write(&file, "one\ntwo\n").unwrap();
        state.apply(Action::OpenPath(file.clone()), &w);
        assert!(pump(&mut state, &w, &rx, |state| state.opening.is_empty()));
        run_git(
            &mut state,
            Action::GitRun {
                op: crate::git::Op::Status,
                paths: vec![file.clone()],
                confirmed: false,
            },
            &w,
        );
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()));
        assert_eq!(state.win().tabs.len(), 2);
        state.win_mut().active_tab = Some(0);

        let mut back = AppState::default();
        back.restore_session(state.session(), &w);
        // The file lands after the git tab was made, and the strip is put
        // back in the session's order; then the answer lands, usually later.
        assert!(pump(&mut back, &w, &rx, |back| back.opening.is_empty()));
        back.settle_pending_active();
        assert!(pump(&mut back, &w, &rx, |back| back.git_jobs.is_empty()));
        let titles: Vec<String> = back.win().tabs.iter().map(|t| back.docs[back.views[&t.id].doc].title()).collect();
        assert_eq!(titles, ["a.txt", "Status: a.txt"]);
        assert_eq!(back.win().active_tab, Some(0), "the git tab took the front");

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// "Reopen closed tab" brings a git tab back, as the command it was — the
    /// same two ways `session.json` keeps one, because it is the same
    /// question asked over a shorter interval. A tab with no file behind it is
    /// exactly the one a path-only stack cannot bring back.
    #[test]
    fn a_closed_git_tab_is_reopened_by_running_it_again() {
        let Some(root) = a_repository("undo-close") else {
            return;
        };
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let file = root.join("a.txt");
        std::fs::write(&file, "one\ntwo\n").unwrap();

        run_git(
            &mut state,
            Action::GitRun {
                op: crate::git::Op::Diff { whitespace: false },
                paths: vec![file.clone()],
                confirmed: false,
            },
            &w,
        );
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()));
        assert_eq!(state.win().tabs.len(), 1);

        somewhere_else_to_look(&mut state);
        state.apply(Action::CloseTab(0), &w);
        // The blank one it was closed in front of is what is left.
        assert_eq!(state.win().tabs.len(), 1);
        // The command, not a path: there is no file this tab could be read
        // back from, which is what used to leave the stack with nothing to
        // pop and reopen showing something else entirely.
        let closed = state.win().closed.last().expect("the git tab was remembered");
        assert!(closed.path.is_none());
        let git = closed.git.as_ref().expect("its command was remembered");
        assert_eq!(git.op, "git_diff");
        assert_eq!(git.root, root);
        assert_eq!(git.rel, vec!["a.txt"]);

        state.apply(Action::ReopenClosedTab, &w);
        assert_eq!(state.win().tabs.len(), 2, "the git tab did not come back");
        let back = state.win().active_tab.expect("it came back in front");
        let doc = state.views[&state.win().tabs[back].id].doc;
        assert_eq!(state.docs[doc].title(), "Diff: a.txt");
        assert!(state.docs[doc].git.is_some());
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()));
        assert!(state.docs[doc].text.to_string().contains("a.txt"));
        assert!(state.win().closed.is_empty(), "reopening did not take it off the stack");

        // A write's output is a record of something that happened, not a
        // question to ask again: closing it remembers nothing, exactly as the
        // session file keeps nothing.
        run_git(
            &mut state,
            Action::GitRun {
                op: crate::git::Op::Checkout {
                    to: "no-such-branch".into(),
                    repo: true,
                },
                paths: vec![root.clone()],
                confirmed: false,
            },
            &w,
        );
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()));
        let last = state.win().tabs.len() - 1;
        state.apply(Action::CloseTab(last), &w);
        assert!(state.win().closed.is_empty(), "a write's output was remembered");

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// A branch switched from a terminal reaches the status line: the
    /// repository's `HEAD` is watched for the files that are open in it, and
    /// what it says is asked again when it is written.
    #[test]
    fn a_branch_switched_outside_the_editor_is_noticed() {
        let Some(root) = a_repository("head") else {
            return;
        };
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let file = root.join("a.txt");
        let doc = state
            .docs
            .insert(Document::new(Some(file.clone()), Rope::from_str("one\n")));
        state.open_doc_tab(doc);
        state.doc_watches_due = true;
        state.sync_doc_watches(&w);

        // The write to it is what asks again, for the folders of the files
        // open under that repository.
        state.git_asks.clear();
        state.apply(Action::FsChanged(vec![(root.join(".git/HEAD"), crate::workers::lsp::Touch::Changed)]), &w);
        assert!(
            state.git_asks.contains(&root),
            "the branch was not asked for again"
        );

        // Everything else written in a `.git` is not news: a fetch writes
        // objects and an index constantly, and a question per file of it is
        // a question per file of it.
        state.git_asks.clear();
        state.apply(Action::FsChanged(vec![(root.join(".git/index"), crate::workers::lsp::Touch::Changed)]), &w);
        assert!(state.git_asks.is_empty());

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// The chrome's text size is the application's and the code's font does not
    /// reach it: alt+wheel over a document turns the code up and leaves the
    /// tabs, the sidebar, the status line and the menus exactly where they
    /// were. What *is* said about a word follows the word.
    #[test]
    fn the_chrome_does_not_follow_the_editors_font() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();

        let chrome = state.ui_font_size();
        assert_eq!(chrome, state.metrics().ui_font_size);
        let note = state.note_font_size();
        assert_eq!(note, state.settings().font_size * 0.75);

        state.apply(Action::AdjustFontSize(4.0), &w);
        assert_eq!(state.ui_font_size(), chrome, "the chrome went with the code");
        assert!(state.note_font_size() > note, "the complaint was left behind");
        assert_eq!(state.note_font_size(), state.settings().font_size * 0.75);

        // Both are metrics, so a theme may say the chrome is bigger and that
        // what is said about a word is the size of the word — but never larger
        // than what it annotates.
        state.metrics_mut().ui_font_size = 200.0;
        state.metrics_mut().note_font_scale = 4.0;
        let clamped = state.metrics().clone().clamped();
        *state.metrics_mut() = clamped;
        assert_eq!(state.ui_font_size(), 32.0);
        assert_eq!(state.note_font_size(), state.settings().font_size);
    }

    /// Two writes to one repository go one at a time. Git locks the index, so
    /// sending both at once is one of them failing on `index.lock` in a way
    /// that reads as the editor's fault rather than as two things having been
    /// asked for at once. Reads never wait.
    #[test]
    fn writes_to_one_repository_go_one_at_a_time() {
        let Some(root) = a_repository("queue") else {
            return;
        };
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        let file = root.join("a.txt");
        std::fs::write(&file, "one\ntwo\n").unwrap();

        run_git(
            &mut state,
            Action::GitRun {
                op: crate::git::Op::Add,
                paths: vec![file.clone()],
                confirmed: false,
            },
            &w,
        );
        run_git(
            &mut state,
            Action::GitRun {
                op: crate::git::Op::Commit {
                    message: "Fix the thing".into(),
                    add: false,
                },
                paths: vec![file.clone()],
                confirmed: true,
            },
            &w,
        );
        // The second is waiting, not running — and the window says something
        // is going on either way.
        assert_eq!(state.git_jobs.len(), 1, "both writes went at once");
        assert_eq!(state.git_queue.len(), 1);
        assert_eq!((state.git_running(), state.git_jobs.len() + state.git_queue.len()), (true, 2));

        // A read does not wait for either of them.
        run_git(
            &mut state,
            Action::GitRun {
                op: crate::git::Op::Status,
                paths: vec![file.clone()],
                confirmed: false,
            },
            &w,
        );
        assert_eq!(state.git_jobs.len(), 2, "a read waited for a write");

        // The commit goes when the add is done, and lands.
        assert!(pump(&mut state, &w, &rx, |state| {
            state.git_jobs.is_empty() && state.git_queue.is_empty()
        }));
        let log = std::process::Command::new("git")
            .args(["log", "-1", "--pretty=format:%s"])
            .current_dir(&root)
            .output()
            .unwrap();
        assert_eq!(String::from_utf8_lossy(&log.stdout).trim(), "Fix the thing");
        assert!(!state.git_running());

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// The tab is there while the command is still running, filling as the
    /// answer arrives — and while it runs, the window says what it is doing
    /// and can be told to stop.
    #[test]
    fn a_run_is_visible_while_it_runs_and_can_be_stopped() {
        let Some(root) = a_repository("running") else {
            return;
        };
        let (w, rx) = Workers::new();
        let mut state = AppState::default();

        run_git(
            &mut state,
            Action::GitRun {
                op: crate::git::Op::Log { long: false },
                paths: vec![root.clone()],
                confirmed: false,
            },
            &w,
        );
        // Before anything has come back: the tab exists, holding the command
        // line and nothing else, and the window says what is running.
        assert_eq!(state.win().tabs.len(), 1);
        let doc = state.views[&state.win().tabs[0].id].doc;
        assert_eq!(
            state.docs[doc].text.to_string(),
            "git log -n 1000 --pretty=format:%h %<(12,trunc)%an %ad %s --date=short --graph --no-color\n\n"
        );
        assert!(state.git_running());

        // It belongs to the window that asked: the one next door has its own
        // work going on and is not doing this.
        state.apply(Action::NewWindow, &w);
        assert!(!state.git_running());
        state.apply(Action::CloseWindow(state.win().id), &w);

        // Cancel is a store into an atomic, and the worker's reply is what
        // clears the job — never this thread deciding it has stopped.
        state.apply(Action::CancelGit, &w);
        for job in state.git_jobs.values() {
            match job {
                GitJob::Run { cancel, .. } => {
                    assert!(cancel.load(std::sync::atomic::Ordering::Relaxed))
                }
                GitJob::Branches { .. } => panic!("nothing was being listed"),
            }
        }
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()));
        assert!(!state.git_running());
        // Stopped or finished, what arrived is still there to read.
        assert!(state.docs[doc].text.to_string().starts_with("git log"));

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// What went wrong is output, and output goes where output goes: a tab
    /// you can scroll, select and copy out of — not a box with an OK button.
    #[test]
    fn a_failure_is_a_tab_you_can_read() {
        let Some(root) = a_repository("failure") else {
            return;
        };
        let (w, rx) = Workers::new();
        let mut state = AppState::default();

        run_git(
            &mut state,
            Action::GitRun {
                op: crate::git::Op::Checkout {
                    to: "no-such-branch".into(),
                    repo: true,
                },
                paths: vec![root.clone()],
                confirmed: false,
            },
            &w,
        );
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()));
        assert_eq!(state.win().tabs.len(), 1);
        assert!(state.win().dialog.is_none(), "a modal, not a tab");

        let doc = state.views[&state.win().tabs[0].id].doc;
        let text = state.docs[doc].text.to_string();
        assert!(text.contains("no-such-branch"), "{text}");
        assert!(text.starts_with("git checkout no-such-branch"), "{text}");
        assert!(state.win().status.contains("failed"), "{}", state.win().status);
        // It is what happened, not something to happen again: reloading it
        // must not re-run a write.
        state.apply(Action::ReloadTab(0), &w);
        assert!(state.git_jobs.is_empty(), "reload re-ran a failed checkout");
        assert!(state.win().status.contains("not something to run again"));
        // But it is remembered, so failing the same way twice is the same tab
        // rather than a pile of them.
        run_git(
            &mut state,
            Action::GitRun {
                op: crate::git::Op::Checkout {
                    to: "no-such-branch".into(),
                    repo: true,
                },
                paths: vec![root.clone()],
                confirmed: false,
            },
            &w,
        );
        assert!(pump(&mut state, &w, &rx, |state| state.git_jobs.is_empty()));
        assert_eq!(state.win().tabs.len(), 1);

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// What only means something in one repository refuses a selection
    /// spanning two, rather than picking one of them and being wrong about
    /// which checkout ends up on which branch.
    #[test]
    fn a_branch_is_switched_in_one_repository_at_a_time() {
        let (Some(alpha), Some(beta)) = (a_repository("alpha"), a_repository("beta")) else {
            return;
        };
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();

        run_git(
            &mut state,
            Action::GitRun {
                op: crate::git::Op::BranchSwitch(String::new()),
                paths: vec![alpha.join("a.txt"), beta.join("a.txt")],
                confirmed: false,
            },
            &w,
        );
        assert!(state.git_jobs.is_empty(), "it asked one of them anyway");
        assert!(state.win().palette.is_none());
        assert!(
            state.win().status.contains("one repository at a time"),
            "{}",
            state.win().status
        );

        // The same selection is fine for something that is per-file: two
        // repositories, two commands, two answers.
        run_git(
            &mut state,
            Action::GitRun {
                op: crate::git::Op::Status,
                paths: vec![alpha.join("a.txt"), beta.join("a.txt")],
                confirmed: false,
            },
            &w,
        );
        assert_eq!(state.git_jobs.len(), 2);

        let _ = crate::workers::delete::dir_all(&alpha);
        let _ = crate::workers::delete::dir_all(&beta);
    }

    /// A switch with no branch asks the repository what it has and offers the
    /// answer as a list — and picking one is the operation running, which is
    /// the same thing typing into the field does.
    #[test]
    fn a_switch_with_no_branch_offers_the_repositorys_own() {
        let Some(root) = a_repository("branches") else {
            return;
        };
        let (w, rx) = Workers::new();
        let mut state = AppState::default();

        run_git(
            &mut state,
            Action::GitRun {
                op: crate::git::Op::BranchSwitch(String::new()),
                paths: vec![root.join("a.txt")],
                confirmed: false,
            },
            &w,
        );
        assert!(state.win().palette.is_none(), "it asked before it listed");
        assert!(pump(&mut state, &w, &rx, |state| state.win().palette.is_some()));

        let palette = state.win().palette.as_ref().expect("a list went up");
        assert!(!palette.kind.takes_the_query(), "a branch is picked, not typed");
        let captions: Vec<&str> = palette.rows().iter().map(|r| r.caption.as_str()).collect();
        assert!(
            captions.iter().any(|c| *c == "master" || *c == "main"),
            "{captions:?}"
        );
        // And the row carries the operation, so picking it is the switch.
        match palette.rows()[0].action() {
            Action::GitRun { op, confirmed, .. } => {
                assert!(confirmed);
                assert!(matches!(op, crate::git::Op::BranchSwitch(name) if !name.is_empty()));
            }
            _ => panic!("not a git run"),
        }

        let _ = crate::workers::delete::dir_all(&root);
    }

    /// A file with something in it to look for, on its own tab.
    fn with_text(text: &str) -> (AppState, Workers, crossbeam_channel::Receiver<Action>, TabId) {
        let (workers, rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(
            Some(crate::testing::temp_path("find.rs")),
            Rope::from_str(text),
        ));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        (state, workers, rx, tab)
    }

    /// Let the find worker answer the row's look and list, asked as the frame
    /// asks them.
    fn settle_find(state: &mut AppState, w: &Workers, rx: &crossbeam_channel::Receiver<Action>, view: TabId) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
        loop {
            if state.wants_matches(view) {
                state.request_matches(view, w);
            }
            let inflight = state.shelves[&view].buffer().is_some_and(|row| row.asked.is_some());
            if !inflight && state.seek_from(view).is_none() {
                return;
            }
            assert!(std::time::Instant::now() < deadline, "the find worker never answered");
            if let Ok(action) = rx.recv_timeout(std::time::Duration::from_millis(200)) {
                state.apply(action, w);
            }
        }
    }

    /// The row is over the file, the view moves as the query is typed, and
    /// Escape is *put it back* — every caret and the scroll.
    ///
    /// The whole of what "incremental" means: `fo` and `foo` are answered from
    /// the same place, so typing narrows one search rather than walking
    /// forward through the file, and nothing that happened while it was being
    /// typed survives closing the row without taking it up.
    #[test]
    fn typing_in_the_find_row_moves_the_view_and_escape_puts_it_back() {
        let (mut state, w, rx, tab) = with_text("alpha\nbeta\nneedle\ngamma\nneedle\n");
        let start = vec![
            Caret { anchor: 0, cursor: 0, goal_col: None, primary: true },
            Caret { anchor: 3, cursor: 3, goal_col: None, primary: false },
        ];
        state.views.get_mut(&tab).unwrap().set_carets(start.clone());

        state.apply(Action::FindInFile { view: tab, pick: true }, &w);
        let shelf = state.shelves.get(&tab).expect("no row over the file");
        assert!(shelf.buffer().is_some(), "the row is about this file");
        assert!(shelf.field.as_ref().unwrap().grab, "the caret starts in the question");
        assert!(!shelf.replace.as_ref().unwrap().grab);

        // Typed a letter at a time: each keystroke is answered from where the
        // reader was, not from where the last letter left the caret.
        state.apply(Action::SetShelfQuery { view: tab, text: "nee".into() }, &w);
        settle_find(&mut state, &w, &rx, tab);
        assert_eq!(state.views[&tab].primary().range(), (11, 14));
        state.apply(Action::SetShelfQuery { view: tab, text: "needle".into() }, &w);
        settle_find(&mut state, &w, &rx, tab);
        assert_eq!(
            state.views[&tab].primary().range(),
            (11, 17),
            "the first match from where the reader was, not the second"
        );
        assert_eq!(state.views[&tab].carets().len(), 1, "a search says one place");

        // Nothing to look for is nothing to show: the reader goes back rather
        // than being left at whatever three letters happened to match.
        state.apply(Action::SetShelfQuery { view: tab, text: String::new() }, &w);
        assert_eq!(state.views[&tab].carets(), start.as_slice());

        state.apply(Action::SetShelfQuery { view: tab, text: "needle".into() }, &w);
        state.apply(Action::DismissShelf { view: tab }, &w);
        assert!(!state.shelves.contains_key(&tab), "the row is gone");
        assert_eq!(
            state.views[&tab].carets(),
            start.as_slice(),
            "and every caret that was there is back, not merely the primary"
        );
    }

    /// Taken up on purpose, the place is kept: Escape after a Next leaves the
    /// reader at the match rather than yanking them back to where they were
    /// three matches ago.
    /// The look as a query is typed is the find worker's, since a query that
    /// matches nothing is a walk of the whole file; and its answer, landing
    /// after the search was taken up, does not pull the carets back.
    #[test]
    fn the_look_as_a_query_is_typed_is_answered_off_the_ui_thread() {
        let (mut state, w, rx, tab) = with_text("needle\nx\nneedle\n");
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret { anchor: 7, cursor: 7, goal_col: None, primary: true }]);
        state.apply(Action::FindInFile { view: tab, pick: true }, &w);
        state.apply(Action::SetShelfQuery { view: tab, text: "nothing".into() }, &w);
        assert_eq!(state.views[&tab].primary().range(), (7, 7), "nothing is looked for on this thread");
        settle_find(&mut state, &w, &rx, tab);
        assert_eq!(state.win().status, "no match");
        assert_eq!(state.views[&tab].primary().range(), (7, 7));

        state.apply(Action::SetShelfQuery { view: tab, text: "needle".into() }, &w);
        state.request_matches(tab, &w);
        state.apply(Action::FindStep { view: tab, forward: true }, &w);
        state.apply(Action::FindStep { view: tab, forward: true }, &w);
        assert_eq!(state.views[&tab].primary().range(), (0, 6), "round past the end");
        settle_find(&mut state, &w, &rx, tab);
        assert_eq!(state.views[&tab].primary().range(), (0, 6), "and the look's answer does not undo it");
    }

    /// An answer about where an earlier look started is not this look's.
    #[test]
    fn a_look_answered_from_somewhere_else_is_not_gone_to() {
        let (mut state, w, rx, tab) = with_text("needle\nx\nneedle\n");
        state.apply(Action::FindInFile { view: tab, pick: true }, &w);
        state.apply(Action::SetShelfQuery { view: tab, text: "needle".into() }, &w);
        let version = state.doc_of(tab).unwrap().version;
        let query = state.buffer_query(tab).unwrap();
        let from = state.seek_from(tab).unwrap();
        state.apply(Action::Sought { view: tab, version, query, from: from + 1, hit: Some((9, 15)) }, &w);
        assert_eq!(state.views[&tab].primary().range(), (0, 0), "a reply for another start is dropped");
        settle_find(&mut state, &w, &rx, tab);
        assert_eq!(state.views[&tab].primary().range(), (0, 6), "and the look is asked again from here");
    }

    /// A look asked for again while the list goes on is asked again: the answer
    /// to the first has been and gone.
    #[test]
    fn a_second_look_does_not_wait_for_the_list() {
        let (mut state, w, _rx, tab) = with_text("needle\nx\nneedle\n");
        state.apply(Action::FindInFile { view: tab, pick: true }, &w);
        state.apply(Action::SetShelfQuery { view: tab, text: "needle".into() }, &w);
        state.request_matches(tab, &w);
        let version = state.doc_of(tab).unwrap().version;
        let (query, from) = (state.buffer_query(tab).unwrap(), state.seek_from(tab).unwrap());
        assert!(!state.wants_matches(tab));
        state.apply(Action::Sought { view: tab, version, query, from, hit: Some((0, 6)) }, &w);
        assert!(!state.wants_matches(tab), "the list is still on its way");
        state.seek(tab);
        assert!(state.wants_matches(tab));
    }

    /// Searching the selection: what every caret has selected is searched and
    /// replaced, and the rest of the file is not.
    #[test]
    fn a_search_of_the_selection_stays_in_what_every_caret_selected() {
        let (mut state, w, rx, tab) = with_text("foo\nfoo foo\nfoo\nfoo foo\n");
        let caret = |anchor, cursor, primary| Caret { anchor, cursor, goal_col: None, primary };
        state.views.get_mut(&tab).unwrap().set_carets(vec![caret(2, 11, true), caret(16, 19, false)]);
        state.apply(Action::FindInFile { view: tab, pick: true }, &w);
        state.apply(Action::SetShelfQuery { view: tab, text: "foo".into() }, &w);
        settle_find(&mut state, &w, &rx, tab);
        // The look has moved the caret onto a match, and the second selection
        // was one: what is searched is the other.
        state.apply(Action::ToggleInSelection { view: tab }, &w);
        settle_find(&mut state, &w, &rx, tab);
        assert_eq!(state.find_matches(tab).unwrap().at, [(4, 7), (8, 11)]);
        assert_eq!(state.views[&tab].primary().range(), (4, 7));
        state.apply(Action::FindStep { view: tab, forward: false }, &w);
        assert_eq!(state.views[&tab].primary().range(), (8, 11), "round inside the selection");

        // The place grows and moves with the text.
        state.apply(Action::SetShelfReplacement { view: tab, text: "fooo".into() }, &w);
        state.apply(Action::ReplaceNext { view: tab }, &w);
        assert_eq!(state.doc_of(tab).unwrap().text.to_string(), "foo\nfoo fooo\nfoo\nfoo foo\n");
        state.apply(Action::ReplaceAll { view: tab }, &w);
        assert_eq!(state.doc_of(tab).unwrap().text.to_string(), "foo\nfooo foooo\nfoo\nfoo foo\n");
        settle_find(&mut state, &w, &rx, tab);
        assert_eq!(state.find_matches(tab).unwrap().at, [(4, 7), (9, 12)]);

        // Off again is the whole file.
        state.apply(Action::ToggleInSelection { view: tab }, &w);
        settle_find(&mut state, &w, &rx, tab);
        assert_eq!(state.find_matches(tab).unwrap().at.len(), 6);

        // Several selections, none of them a match, made with the row up.
        state.views.get_mut(&tab).unwrap().set_carets(vec![caret(0, 8, true), caret(14, 21, false)]);
        state.apply(Action::ToggleInSelection { view: tab }, &w);
        settle_find(&mut state, &w, &rx, tab);
        assert_eq!(state.find_matches(tab).unwrap().at, [(0, 3), (4, 7), (15, 18)]);
    }

    /// Nothing selected is nothing to search in, and it is said.
    #[test]
    fn searching_the_selection_needs_one() {
        let (mut state, w, _rx, tab) = with_text("foo\n");
        state.apply(Action::FindInFile { view: tab, pick: true }, &w);
        state.apply(Action::ToggleInSelection { view: tab }, &w);
        assert!(state.shelves[&tab].buffer().unwrap().within.is_none());
        assert_eq!(state.win().status, "nothing is selected to search in");
    }

    #[test]
    fn a_search_taken_up_is_not_taken_back() {
        let (mut state, w, rx, tab) = with_text("needle\nx\nneedle\n");
        state.apply(Action::FindInFile { view: tab, pick: true }, &w);
        state.apply(Action::SetShelfQuery { view: tab, text: "needle".into() }, &w);
        settle_find(&mut state, &w, &rx, tab);
        state.apply(Action::FindStep { view: tab, forward: true }, &w);
        let found = state.views[&tab].primary().range();
        assert_eq!(found, (9, 15), "the one after the one it was showing");
        assert!(
            state.shelves[&tab].buffer().unwrap().origin.is_none(),
            "there is nowhere to be put back to any more"
        );
        state.apply(Action::DismissShelf { view: tab }, &w);
        assert_eq!(state.views[&tab].primary().range(), found);
        // And the question is remembered, for the next row and for the Up key.
        assert_eq!(state.searches.first().map(String::as_str), Some("needle"));
    }

    /// The chord that needs no row: what is under the caret, forwards and
    /// backwards, for every caret there is.
    #[test]
    fn find_next_takes_the_word_under_the_caret_with_no_row_at_all() {
        let (mut state, w, _rx, tab) = with_text("needle one\nneedle two\nneedle three\n");
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret {
            anchor: 0,
            cursor: 3,
            goal_col: None,
            primary: true,
        }]);
        state.apply(Action::FindStep { view: tab, forward: true }, &w);
        assert!(!state.shelves.contains_key(&tab), "nothing was opened");
        assert_eq!(state.views[&tab].primary().range(), (11, 14), "the next `nee`");

        state.apply(Action::FindStep { view: tab, forward: false }, &w);
        assert_eq!(state.views[&tab].primary().range(), (0, 3), "and back again");

        // Every caret moves, not the primary one (the third rule): two carets
        // in two words each step to their own next occurrence.
        state.views.get_mut(&tab).unwrap().set_carets(vec![
            Caret { anchor: 0, cursor: 6, goal_col: None, primary: true },
            Caret { anchor: 11, cursor: 17, goal_col: None, primary: false },
        ]);
        state.apply(Action::FindStep { view: tab, forward: true }, &w);
        let carets = state.views[&tab].carets();
        assert_eq!(carets.len(), 2, "both of them are still there");
        assert_eq!(carets[0].range(), (11, 17));
        assert_eq!(carets[1].range(), (22, 28));
    }

    /// Replace rewrites the one the caret is on and goes to the next, and the
    /// first press — with the caret nowhere near a match — is exactly Next.
    /// So there is no press of it that rewrites text nobody was shown.
    #[test]
    fn replace_next_rewrites_the_match_it_is_on_and_moves_on() {
        let (mut state, w, rx, tab) = with_text("Needle x needle y NEEDLE\n");
        state.apply(Action::FindInFile { view: tab, pick: true }, &w);
        state.apply(Action::SetShelfQuery { view: tab, text: "needle".into() }, &w);
        state.apply(Action::SetShelfReplacement { view: tab, text: "pin".into() }, &w);
        settle_find(&mut state, &w, &rx, tab);
        // Case off, so the row is showing the first of the three.
        assert_eq!(state.views[&tab].primary().range(), (0, 6));

        state.apply(Action::ReplaceNext { view: tab }, &w);
        let doc = state.views[&tab].doc;
        assert_eq!(state.docs[doc].text.to_string(), "pin x needle y NEEDLE\n");
        assert_eq!(state.views[&tab].primary().range(), (6, 12), "on to the next one");

        // And with the capitals kept, each replacement is dressed like what it
        // replaced rather than like what was typed in the box.
        state.apply(Action::TogglePreserveCase { view: tab }, &w);
        state.apply(Action::ReplaceAll { view: tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "pin x pin y PIN\n");
    }

    /// A needle that overlaps itself is replaced as many times as it occurs.
    ///
    /// Every match becomes a caret and carets that touch are merged, so hits
    /// that overlapped arrived at `set_carets` as one selection with a
    /// replacement each — `Fill` takes `parts[index]`, so all but the first
    /// went on the floor and the status line reported the count of the list
    /// rather than of the edit.
    #[test]
    fn replacing_something_that_overlaps_itself_replaces_all_of_it() {
        let (mut state, w, _rx, tab) = with_text("aaaa\n");
        let doc = state.views[&tab].doc;
        state.apply(Action::FindInFile { view: tab, pick: true }, &w);
        state.apply(Action::SetShelfQuery { view: tab, text: "aa".into() }, &w);
        state.apply(Action::SetShelfReplacement { view: tab, text: "b".into() }, &w);
        state.apply(Action::ReplaceAll { view: tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "bb\n", "two pairs, two replacements");
        assert_eq!(state.win().status, "replaced 2 matches");

        // The same thing spelled the way somebody actually meets it: a run of
        // spaces halved by hand.
        let (mut state, w, _rx, tab) = with_text("a    b\n");
        let doc = state.views[&tab].doc;
        state.apply(Action::FindInFile { view: tab, pick: true }, &w);
        state.apply(Action::SetShelfQuery { view: tab, text: "  ".into() }, &w);
        state.apply(Action::SetShelfReplacement { view: tab, text: " ".into() }, &w);
        state.apply(Action::ReplaceAll { view: tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "a  b\n");
    }

    /// Up walks back through what has been searched for and Down walks
    /// forward, and walking past the end of the walk gives back what was being
    /// typed — not somebody else's question.
    #[test]
    fn the_query_box_walks_back_through_the_searches() {
        let (mut state, w, rx, tab) = with_text("alpha beta\n");
        state.searches = vec!["beta".into(), "alpha".into()];

        state.apply(Action::FindInFile { view: tab, pick: true }, &w);
        state.apply(Action::SetShelfQuery { view: tab, text: "al".into() }, &w);
        state.apply(Action::ShelfHistory { view: tab, older: true }, &w);
        settle_find(&mut state, &w, &rx, tab);
        assert_eq!(state.shelves[&tab].query(), "beta");
        assert_eq!(state.views[&tab].primary().range(), (6, 10), "and the view goes there");
        state.apply(Action::ShelfHistory { view: tab, older: true }, &w);
        assert_eq!(state.shelves[&tab].query(), "alpha");
        state.apply(Action::ShelfHistory { view: tab, older: true }, &w);
        assert_eq!(state.shelves[&tab].query(), "alpha", "the end of the list is the end");

        state.apply(Action::ShelfHistory { view: tab, older: false }, &w);
        assert_eq!(state.shelves[&tab].query(), "beta");
        state.apply(Action::ShelfHistory { view: tab, older: false }, &w);
        assert_eq!(state.shelves[&tab].query(), "al", "what was being typed, back again");
        assert!(state.shelves[&tab].history.is_none());
    }

    /// The row over a file takes a pattern: a match is as wide as what it
    /// matched, a replacement names its groups, and a pattern that does not
    /// compile is said rather than searched for.
    #[test]
    fn the_find_row_takes_a_pattern() {
        let (mut state, w, rx, tab) = with_text("a=1 b=22\n");
        state.apply(Action::FindInFile { view: tab, pick: true }, &w);
        state.apply(Action::ToggleRegex { view: tab }, &w);
        state.apply(Action::SetShelfQuery { view: tab, text: r"(\w)=(\d+)".into() }, &w);
        settle_find(&mut state, &w, &rx, tab);
        assert_eq!(state.views[&tab].primary().range(), (0, 3), "the first match, whole");
        state.apply(Action::FindStep { view: tab, forward: true }, &w);
        assert_eq!(state.views[&tab].primary().range(), (4, 8));

        state.apply(Action::SetShelfReplacement { view: tab, text: "$2$1".into() }, &w);
        state.apply(Action::ReplaceAll { view: tab }, &w);
        let doc = state.views[&tab].doc;
        assert_eq!(state.docs[doc].text.to_string(), "1a 22b\n");

        state.apply(Action::SetShelfQuery { view: tab, text: "(".into() }, &w);
        assert!(state.win().status.starts_with("not a pattern"), "{}", state.win().status);
    }

    /// What is selected in the text is the question when the row is up already;
    /// what the search selected itself, and a key struck in the field, is not.
    #[test]
    fn the_chord_again_asks_about_a_new_selection() {
        let (mut state, w, rx, tab) = with_text("foo food\nbar\nbar\n");
        state.apply(Action::FindInFile { view: tab, pick: true }, &w);
        state.apply(Action::ToggleRegex { view: tab }, &w);
        state.apply(Action::SetShelfQuery { view: tab, text: "fo+".into() }, &w);
        settle_find(&mut state, &w, &rx, tab);
        assert_eq!(state.views[&tab].primary().range(), (0, 3));
        state.apply(Action::FindInFile { view: tab, pick: true }, &w);
        assert_eq!(state.shelves[&tab].query(), "fo+", "a match is not a new question");

        let picked = Caret { anchor: 9, cursor: 12, goal_col: None, primary: true };
        state.views.get_mut(&tab).unwrap().set_carets(vec![picked]);
        state.apply(Action::FindInFile { view: tab, pick: false }, &w);
        assert_eq!(state.shelves[&tab].query(), "fo+");
        state.apply(Action::FindInFile { view: tab, pick: true }, &w);
        assert_eq!(state.shelves[&tab].query(), "bar");
        assert!(state.shelves[&tab].field.as_ref().unwrap().grab);
        settle_find(&mut state, &w, &rx, tab);
        assert_eq!(state.views[&tab].primary().range(), (9, 12), "where it was picked");
        state.apply(Action::DismissShelf { view: tab }, &w);
        assert_eq!(state.views[&tab].primary().range(), (9, 12));
    }

    /// A line break in a replacement is the file's own, and whole words are
    /// looked for again when what ends a word changes.
    #[test]
    fn a_replacement_breaks_lines_and_new_separators_ask_again() {
        let (mut state, w, rx, tab) = with_text("a,b\r\nc\r\n");
        state.apply(Action::FindInFile { view: tab, pick: true }, &w);
        state.apply(Action::ToggleRegex { view: tab }, &w);
        state.apply(Action::SetShelfQuery { view: tab, text: ",".into() }, &w);
        state.apply(Action::SetShelfReplacement { view: tab, text: r"\n".into() }, &w);
        state.apply(Action::ReplaceAll { view: tab }, &w);
        settle_find(&mut state, &w, &rx, tab);
        assert_eq!(state.docs[state.views[&tab].doc].text.to_string(), "a\r\nb\r\nc\r\n");

        state.apply(Action::ToggleWholeWord { view: tab }, &w);
        state.apply(Action::SetShelfQuery { view: tab, text: "b".into() }, &w);
        settle_find(&mut state, &w, &rx, tab);
        assert!(state.find_matches(tab).is_some());
        state.settings.word_separators.push('b');
        assert!(state.find_matches(tab).is_none() && state.wants_matches(tab));
        settle_find(&mut state, &w, &rx, tab);
        assert!(state.find_matches(tab).is_some());
    }

    /// A line in a long file is stepped through off this thread, once.
    #[test]
    fn a_step_in_an_enormous_line_waits_for_the_worker() {
        let (mut state, w, rx, tab) = with_text(&format!("a1{}a2\n", " ".repeat(200_000)));
        state.apply(Action::FindInFile { view: tab, pick: true }, &w);
        state.apply(Action::ToggleRegex { view: tab }, &w);
        state.apply(Action::SetShelfQuery { view: tab, text: r"a\d".into() }, &w);
        state.apply(Action::FindStep { view: tab, forward: false }, &w);
        assert_eq!(state.views[&tab].primary().range(), (0, 0));
        settle_find(&mut state, &w, &rx, tab);
        assert_eq!(state.views[&tab].primary().range(), (200_002, 200_004), "round to the last");
    }

    /// The marks come from the worker, and only while they are about this text
    /// and this question: an answer for a query two keystrokes old is dropped,
    /// and an edit takes the bands away until the next answer arrives.
    #[test]
    fn the_marks_are_dropped_when_they_stop_being_about_what_is_asked() {
        let (mut state, w, _rx, tab) = with_text("needle needle\n");
        let doc = state.views[&tab].doc;
        let version = state.docs[doc].version;
        state.apply(Action::FindInFile { view: tab, pick: true }, &w);
        state.apply(Action::SetShelfQuery { view: tab, text: "needle".into() }, &w);

        let answer = |query: &str, at: Vec<usize>| tab::Matches {
            query: needle::Query { text: query.into(), ..Default::default() },
            at: at.into_iter().map(|start| (start, start + query.chars().count())).collect(),
            truncated: false,
            separators: Settings::default().word_separators,
        };
        // The question that is no longer being asked.
        state.apply(
            Action::Matched { view: tab, version, matches: answer("needl", vec![0, 7]) },
            &w,
        );
        assert!(state.find_matches(tab).is_none(), "not about what is in the box");

        state.apply(
            Action::Matched { view: tab, version, matches: answer("needle", vec![0, 7]) },
            &w,
        );
        let found = state.find_matches(tab).expect("the answer to what was asked");
        assert_eq!(found.at, [(0, 6), (7, 13)]);
        assert_eq!(found.touching(7, 13), [(7, 13)], "what a window touches is a slice of it");

        // An edit moves every offset after it, so what is on hand describes
        // text that is gone and nothing is drawn from it.
        state.apply(Action::Edit { tab, op: EditOp::Insert("x".into()) }, &w);
        assert!(state.find_matches(tab).is_none(), "not about this text any more");
        assert!(state.wants_matches(tab), "and the frame asks again");
    }

    /// The font is read off the UI thread, once per name and not per frame.
    ///
    /// The name is a text field on the settings page, so this is asked about
    /// on every keystroke: one read in flight, the frame asks again when the
    /// answer stops being about what the setting says, and a reply about a
    /// name typed past is dropped — with the flag cleared first, or the font
    /// could never be asked for again.
    #[test]
    fn the_font_is_asked_for_once_and_only_about_the_name_that_stands() {
        let (mut state, w, _rx, _tab) = with_text("x\n");

        use crate::workers::fonts::{Faces, Wanted};
        let font = |state: &AppState| state.font_faces().map(|(wanted, _)| wanted.font.clone());
        let answer = |name: &str, faces: Faces| Action::FontRead {
            wanted: Wanted { font: name.into(), weight: 400, fallback: String::new() },
            faces,
        };

        // Nobody has asked for a font: answered here, with no worker troubled.
        state.sync_font(&w);
        assert_eq!(font(&state).as_deref(), Some(""));
        assert!(!state.font_inflight);

        state.settings_mut().font = "Fancy.ttf".into();
        state.sync_font(&w);
        assert!(state.font_inflight, "one read went out");
        // Typing on does not queue a second: one in flight is the coalescing.
        state.settings_mut().font = "Fancy-Bold.ttf".into();
        state.sync_font(&w);
        assert!(state.font_inflight);

        // The answer for the name that was typed past is dropped, and the job
        // is over all the same.
        state.apply(answer("Fancy.ttf", Faces::default()), &w);
        assert!(!state.font_inflight, "the job is over either way");
        assert_eq!(font(&state).as_deref(), Some(""), "still the one on the screen");

        // So the frame asks again, and that answer stands.
        state.sync_font(&w);
        assert!(state.font_inflight);
        let faces = Faces { font: Some(egui::FontData::from_owned(vec![4, 5])), fallback: None };
        state.apply(answer("Fancy-Bold.ttf", faces.clone()), &w);
        assert_eq!(state.font_faces().map(|(_, held)| held), Some(&faces));
        state.sync_font(&w);
        assert!(!state.font_inflight, "nothing is asked again for an answer that stands");

        // Another weight or another fallback is another question.
        state.settings_mut().font_weight = 700;
        state.sync_font(&w);
        assert!(state.font_inflight);
        state.settings_mut().font_weight = 400;
        state.apply(answer("Fancy-Bold.ttf", faces), &w);
        state.settings_mut().font_fallback = "Some Chinese".into();
        state.sync_font(&w);
        assert!(state.font_inflight);
        state.font_inflight = false;
        state.settings_mut().font_fallback.clear();

        // A name nothing answers to is an answer: the built-in font stays, and
        // it is not asked for over and over.
        state.settings_mut().font = "nothing-is-called-this".into();
        state.sync_font(&w);
        state.apply(answer("nothing-is-called-this", Faces::default()), &w);
        assert_eq!(font(&state).as_deref(), Some("nothing-is-called-this"));
        state.sync_font(&w);
        assert!(!state.font_inflight);
    }

    /// A reply that is dropped still ends the job it was the answer to.
    ///
    /// `inflight` is the whole of the coalescing here — there is no `dirty` to
    /// redispatch on — so a way out of the reply arm that leaves it standing is
    /// a view that can never ask again. Typing faster than the worker answers
    /// is the ordinary way to produce one, and the failure is silent: find goes
    /// on working, and the marks and the count simply never come back.
    #[test]
    fn a_reply_that_is_dropped_still_lets_the_next_one_be_asked_for() {
        let (mut state, w, _rx, tab) = with_text("alpha\nneedle\ngamma\nneedle\n");
        let doc = state.views[&tab].doc;
        let version = state.docs[doc].version;
        state.apply(Action::FindInFile { view: tab, pick: true }, &w);
        state.apply(Action::SetShelfQuery { view: tab, text: "nee".into() }, &w);

        // The frame dispatches, and the user types on while it runs.
        state.request_matches(tab, &w);
        assert!(state.shelves[&tab].buffer().unwrap().asked.is_some(), "a job went out");
        assert!(!state.wants_matches(tab), "and one in flight is enough");
        state.apply(Action::SetShelfQuery { view: tab, text: "needle".into() }, &w);
        assert!(state.wants_matches(tab), "another question does not wait for it");

        // Right about the text, wrong about the question: dropped, and the job
        // it belonged to is over all the same.
        state.apply(
            Action::Matched {
                view: tab,
                version,
                matches: tab::Matches {
                    separators: Settings::default().word_separators,
                    query: needle::Query { text: "nee".into(), ..Default::default() },
                    at: vec![(6, 9), (20, 23)],
                    truncated: false,
                },
            },
            &w,
        );
        assert!(state.shelves[&tab].buffer().unwrap().asked.is_none(), "the job is over either way");
        assert!(state.wants_matches(tab), "so the question in the box gets asked");
    }

    /// The count is read the way the marks are, or the two disagree.
    ///
    /// The look's answer (`sought`) reports before the list's own reply, so the
    /// list on hand can be about text that has moved on — and the painter has
    /// already stopped drawing it by then. Silence until the list arrives is
    /// the honest answer.
    #[test]
    fn the_count_says_nothing_while_the_marks_are_not_being_drawn() {
        let (mut state, w, _rx, tab) = with_text("needle needle needle\n");
        let doc = state.views[&tab].doc;
        let version = state.docs[doc].version;
        state.apply(Action::FindInFile { view: tab, pick: true }, &w);
        state.apply(Action::SetShelfQuery { view: tab, text: "needle".into() }, &w);
        state.apply(
            Action::Matched {
                view: tab,
                version,
                matches: tab::Matches {
                    separators: Settings::default().word_separators,
                    query: needle::Query { text: "needle".into(), ..Default::default() },
                    at: vec![(0, 6), (7, 13), (14, 20)],
                    truncated: false,
                },
            },
            &w,
        );
        assert_eq!(state.win().status, "1 of 3");

        // An edit, then a step: the marks are gone and the count goes with
        // them rather than counting against text that is no longer there.
        state.apply(Action::Edit { tab, op: EditOp::Insert("xx".into()) }, &w);
        assert!(state.find_matches(tab).is_none());
        state.set_status("");
        state.seek(tab);
        let version = state.docs[doc].version;
        let query = state.buffer_query(tab).unwrap();
        let from = state.seek_from(tab).unwrap();
        state.apply(Action::Sought { view: tab, version, query, from, hit: Some((2, 8)) }, &w);
        assert_eq!(state.views[&tab].primary().range(), (2, 8), "the look's answer was gone to");
        assert_eq!(state.win().status, "", "no count while there are no marks");
    }

    /// An emoji is one step of the arrow keys, however many characters it is
    /// made of, for every caret.
    #[test]
    fn the_arrows_step_over_a_whole_grapheme_at_every_caret() {
        let family = "👨\u{200d}👩\u{200d}👧";
        let text = format!("{family}x\n🇫🇷y\n");
        let (mut state, w, _rx, tab) = with_text(&text);
        let second = text.chars().position(|c| c == '\n').unwrap() + 1;
        let caret = |at: usize| Caret { anchor: at, cursor: at, goal_col: None, primary: false };
        let mut carets = vec![caret(0), caret(second)];
        carets[0].primary = true;
        state.views.get_mut(&tab).unwrap().set_carets(carets);
        let at = |state: &AppState| -> Vec<usize> {
            state.views[&tab].carets().iter().map(|c| c.cursor).collect()
        };

        state.apply(Action::MoveCursor { tab, motion: Motion::Right, extend: false }, &w);
        assert_eq!(at(&state), [5, second + 2]);
        state.apply(Action::MoveCursor { tab, motion: Motion::Right, extend: false }, &w);
        assert_eq!(at(&state), [6, second + 3]);
        state.apply(Action::MoveCursor { tab, motion: Motion::Left, extend: false }, &w);
        state.apply(Action::MoveCursor { tab, motion: Motion::Left, extend: false }, &w);
        assert_eq!(at(&state), [0, second]);
    }

    /// Backspace and Delete take a whole emoji, at every caret, and the carets
    /// after the first survive at the right offsets. A CRLF is still one.
    #[test]
    fn backspace_and_delete_take_a_whole_grapheme() {
        let text = "a👍🏽b🇫🇷c\r\nd";
        let (out, carets) = at_carets(text, &[(3, 3), (6, 6)], EditOp::Backspace);
        assert_eq!(out, "abc\r\nd");
        assert_eq!(carets, [(1, 1), (2, 2)]);

        let (out, carets) = at_carets(text, &[(1, 1), (4, 4)], EditOp::Delete);
        assert_eq!(out, "abc\r\nd");
        assert_eq!(carets, [(1, 1), (2, 2)]);

        let (out, _) = at_carets(text, &[(9, 9)], EditOp::Backspace);
        assert_eq!(out, "a👍🏽b🇫🇷cd");
        let (out, _) = at_carets(text, &[(7, 7)], EditOp::Delete);
        assert_eq!(out, "a👍🏽b🇫🇷cd");
    }

    /// A completion that brings an import, accepted, and the question about the
    /// import still out.
    fn accepted_with_an_import() -> (AppState, Workers, TabId, DocId, u64) {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str("use std;\n\nHas\n");
        state.docs[doc].version += 1;
        state.docs[doc].lsp_open = true;
        state.docs[doc].lsp_synced = state.docs[doc].version;
        let caret = Caret { anchor: 13, cursor: 13, goal_col: None, primary: true };
        state.views.get_mut(&tab).unwrap().set_carets(vec![caret]);
        let request = complete(&mut state, tab, 13);
        let row = crate::workers::lsp::Completion { resolvable: true, ..completion("HashMap", "HashMap") };
        state.apply(Action::LspReply { request, reply: LspReply::Completions { items: vec![row], incomplete: false, commits: None } }, &w);
        state.apply(Action::AcceptCompletion { index: None }, &w);
        let request = state.asks.iter().find(|(_, ask)| ask.kind == Ask::Resolve).map(|(id, _)| *id).expect("asked");
        (state, w, tab, doc, request)
    }

    /// Typed in full before it was accepted, a name still brings its import.
    #[test]
    fn a_name_already_typed_brings_its_import() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str("use std;\n\nHashMap\n");
        state.docs[doc].version += 1;
        state.docs[doc].lsp_open = true;
        state.docs[doc].lsp_synced = state.docs[doc].version;
        state.views.get_mut(&tab).unwrap().set_cursor(17, false);
        let request = complete(&mut state, tab, 17);
        let row = crate::workers::lsp::Completion { resolvable: true, ..completion("HashMap", "HashMap") };
        state.apply(Action::LspReply { request, reply: LspReply::Completions { items: vec![row], incomplete: false, commits: None } }, &w);
        state.apply(Action::AcceptCompletion { index: None }, &w);
        assert!(state.completions().is_none());
        let request = state.asks.iter().find(|(_, ask)| ask.kind == Ask::Resolve).map(|(id, _)| *id).expect("asked");
        let span = crate::workers::lsp::Span { line: 1, character: 0, end_line: 1, end_character: 0 };
        state.apply(Action::LspReply { request, reply: LspReply::Resolved(vec![(span, "use map;\n".into())]) }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "use std;\nuse map;\n\nHashMap\n");
    }

    /// A placeholder a snippet writes in several places is typed in all of
    /// them, at every caret, and is one step back.
    #[test]
    fn a_placeholder_written_twice_is_typed_twice() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str("fo\nfo\n");
        state.docs[doc].version += 1;
        let caret = |at, primary| Caret { anchor: at, cursor: at, goal_col: None, primary };
        state.views.get_mut(&tab).unwrap().set_carets(vec![caret(2, true), caret(5, false)]);
        let request = complete(&mut state, tab, 2);
        let row = crate::workers::lsp::Completion { snippet: true, ..completion("for", "for ${1:i}; $1++") };
        state.apply(Action::LspReply { request, reply: LspReply::Completions { items: vec![row], incomplete: false, commits: None } }, &w);
        state.apply(Action::AcceptCompletion { index: None }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "for i; i++\nfor i; i++\n");
        assert_eq!(state.views[&tab].carets().len(), 4);
        assert_eq!(state.views[&tab].cursor(), 5);
        state.apply(Action::Edit { tab, op: EditOp::Insert("n".into()) }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "for n; n++\nfor n; n++\n");
        state.apply(Action::Undo { tab }, &w);
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "fo\nfo\n");
        assert_eq!(state.views[&tab].carets().len(), 2);
    }

    /// Taken back before its import came, a completion imports nothing, and
    /// can still be put back.
    #[test]
    fn an_undone_completion_imports_nothing() {
        let import = |line| {
            let span = crate::workers::lsp::Span { line, character: 0, end_line: line, end_character: 0 };
            LspReply::Resolved(vec![(span, "use map;\n".into())])
        };
        let (mut state, w, tab, doc, request) = accepted_with_an_import();
        state.apply(Action::Undo { tab }, &w);
        state.apply(Action::LspReply { request, reply: import(1) }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "use std;\n\nHas\n");
        state.apply(Action::Redo { tab }, &w);
        assert!(state.docs[doc].text.to_string().contains("HashMap"));

        // Typed on since is not taken back.
        let (mut state, w, tab, doc, request) = accepted_with_an_import();
        state.apply(Action::Edit { tab, op: EditOp::Insert(":".into()) }, &w);
        state.apply(Action::LspReply { request, reply: import(1) }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "use std;\nuse map;\n\nHashMap:\n");
    }

    /// A save waiting on the formatter is written whatever becomes of the
    /// question, the view it was asked from included.
    #[test]
    fn a_save_outlives_its_view_and_its_answer() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.apply(Action::CloneTab(0), &w);
        let other = state.views.keys().copied().find(|id| *id != tab).unwrap();
        let request = ask(&mut state, tab, Ask::Format);
        state.asks.get_mut(&request).unwrap().save = true;
        let saves = state.saving.len();
        state.apply(Action::CloseView(tab), &w);
        assert!(!state.views.contains_key(&tab) && state.docs.contains_key(doc));
        state.apply(Action::Edit { tab: other, op: EditOp::Insert("b".into()) }, &w);
        state.apply(Action::LspReply { request, reply: LspReply::Empty }, &w);
        assert_eq!(state.saving.len(), saves + 1);
    }

    /// The same with a formatter of the project's, which answers by itself.
    #[test]
    fn a_save_outlives_its_view_while_a_formatter_runs() {
        let (mut state, w, tab) = with_a_file();
        let path = state.docs[state.views[&tab].doc].path.clone().unwrap();
        state.apply(Action::CloneTab(0), &w);
        let front = state.active_tab_id().unwrap();
        state.format_settings = std::sync::Arc::new(crate::user::format::Format { on_save: true, ..Default::default() });
        state.apply(Action::Save { format: true }, &w);
        let request = *state.formats.keys().next().expect("a job with a save behind it");
        state.apply(Action::CloseView(front), &w);
        assert!(!state.is_saving(&path));
        state.apply(Action::LaidOut { request, laid: crate::workers::format::Laid::Unchanged }, &w);
        assert!(state.is_saving(&path));
    }

    /// A server that sends all of the file back is laying it out as a
    /// formatter does, and the save waits for what changed to be found.
    #[test]
    fn a_layout_of_the_whole_file_goes_the_way_of_a_formatters() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let path = state.docs[doc].path.clone().unwrap();
        state.docs[doc].text = Rope::from_str("a=1\nb = 2\nc = 3\n");
        let request = ask(&mut state, tab, Ask::Format);
        state.asks.get_mut(&request).unwrap().save = true;
        let span = crate::workers::lsp::Span { line: 0, character: 0, end_line: 3, end_character: 0 };
        let edits = vec![(span, "a = 1\nb = 2\nc = 3\n".to_string())];
        state.apply(Action::LspReply { request, reply: LspReply::Edits(vec![Fix::Edit { path: path.clone(), version: None, edits }]) }, &w);
        assert!(!state.is_saving(&path) && state.save_waiting(doc));
        let request = *state.formats.keys().next().expect("being narrowed");
        state.views.get_mut(&tab).unwrap().set_cursor(8, false);
        let splice = |at| crate::workers::format::Splice { start: at, end: at, text: " ".into() };
        state.apply(Action::LaidOut { request, laid: crate::workers::format::Laid::Edits(vec![splice(1), splice(2)]) }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "a = 1\nb = 2\nc = 3\n");
        assert_eq!(state.views[&tab].cursor(), 10, "the caret is where it was in the text");
        assert!(state.is_saving(&path));
    }

    /// Saved under another name while the server was at it, the buffer is
    /// still what is laid out, and never the file it used to be.
    #[test]
    fn a_format_answer_follows_the_buffer_to_its_new_name() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let was = state.docs[doc].path.clone().unwrap();
        let request = ask(&mut state, tab, Ask::Format);
        let now = crate::testing::temp_path("laid-out-elsewhere.rs");
        state.docs[doc].path = Some(now);
        let span = crate::workers::lsp::Span { line: 0, character: 0, end_line: 0, end_character: 0 };
        let edits = vec![(span, "// ".to_string())];
        state.apply(Action::LspReply { request, reply: LspReply::Edits(vec![Fix::Edit { path: was, version: None, edits }]) }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "// fn main() {}\n");
    }

    /// An import that goes in where the name is being typed goes before it,
    /// and the caret stays with the name.
    #[test]
    fn a_completion_typed_where_its_import_goes_keeps_the_caret() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str("Pa\n");
        state.docs[doc].version += 1;
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret::at(2)]);
        let request = complete(&mut state, tab, 2);
        let span = crate::workers::lsp::Span { line: 0, character: 0, end_line: 0, end_character: 0 };
        let row = crate::workers::lsp::Completion { extra: vec![(span, "import x\n".into())], ..completion("Path", "Path") };
        state.apply(Action::LspReply { request, reply: LspReply::Completions { items: vec![row], incomplete: false, commits: None } }, &w);
        state.apply(Action::AcceptCompletion { index: None }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "import x\nPath\n");
        assert_eq!(state.views[&tab].cursor(), 13);
    }

    /// References asked for in one window are listed there, whichever is in
    /// front when they come.
    #[test]
    fn a_list_opens_in_the_window_that_asked() {
        let (mut state, w, tab) = with_a_file();
        let here = state.window;
        let request = ask(&mut state, tab, Ask::References);
        state.apply(Action::NewWindow, &w);
        assert_ne!(state.window, here);
        state.apply(Action::LspReply { request, reply: LspReply::Locations(Vec::new()) }, &w);
        assert!(state.win_by(here).unwrap().palette.is_some());
        assert_eq!(state.window, here);
    }

    fn complaint(line: usize, severity: Severity, message: &str) -> document::Diagnostic {
        document::Diagnostic {
            said: Default::default(),
            line,
            start_u16: 0,
            end_line: line,
            end_u16: 1,
            severity,
            message: message.into(),
            source: None,
            unused: false,
            deprecated: false,
            related: Vec::new(),
            page: None,
        }
    }

    /// What is wrong is listed worst first, in the files open and in those a
    /// server speaks of without having been told of them, until it goes.
    #[test]
    fn the_problems_of_every_file_are_listed_while_their_server_runs() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let here = state.docs[doc].path.clone().unwrap();
        let there = here.with_file_name("never-opened.rs");
        state.docs[doc].language = Language::Rust;
        state.docs[doc].lsp_open = true;
        let by = server(&state, doc);
        let say = |state: &mut AppState, path: &Path, items| {
            state.apply(Action::Diagnostics { by: by.clone(), path: path.to_path_buf(), version: None, said: Default::default(), items }, &w);
        };
        say(&mut state, &here, vec![complaint(0, Severity::Warning, "mild\nand more")]);
        say(&mut state, &there, vec![complaint(4, Severity::Error, "bad")]);
        let listed = |state: &mut AppState| -> Vec<String> {
            state.win_mut().palette = None;
            state.apply(Action::ShowProblems, &w);
            state.win().palette.iter().flat_map(|palette| palette.rows()).map(|row| row.caption.clone()).collect()
        };
        let rows = listed(&mut state);
        assert_eq!(rows.len(), 2, "{rows:?}");
        assert!(rows[0].starts_with("bad  ") && rows[0].ends_with("never-opened.rs:5:1"), "{rows:?}");
        assert!(rows[1].starts_with("mild  "), "{rows:?}");
        assert_eq!(state.docs.len(), 1, "listing opens nothing");

        // Taken back by the server, and forgotten when the server is gone.
        say(&mut state, &there, Vec::new());
        assert_eq!(listed(&mut state).len(), 1);
        say(&mut state, &there, vec![complaint(4, Severity::Error, "bad")]);
        state.apply(Action::LspStatusChanged { language: Language::Rust, root: by.1.clone(), status: LspStatus::Stopped }, &w);
        assert!(state.elsewhere.is_empty());
    }

    /// A move is followed by what refers to the file only once it has happened
    /// and the user has said so, and not over text typed meanwhile.
    #[test]
    fn what_refers_to_a_moved_file_follows_it_when_the_user_says() {
        for typed in [false, true] {
            let (mut state, w, tab) = with_a_file();
            let doc = state.views[&tab].doc;
            state.docs[doc].lsp_open = true;
            let from = state.docs[doc].path.clone().unwrap();
            let to = from.with_file_name("moved-by-a-test.rs");
            let request = state.next_ask;
            state.move_files(vec![(from.clone(), to.clone())], &w);
            let span = crate::workers::lsp::Span { line: 0, character: 0, end_line: 0, end_character: 0 };
            let fix = Fix::Edit { path: from.clone(), version: None, edits: vec![(span, "// ".into())] };
            state.apply(Action::LspReply { request, reply: LspReply::Edits(vec![fix]) }, &w);
            assert!(state.win().dialog.is_none(), "asked before the file has moved");
            if typed {
                typed_into(&mut state, &w, tab);
            }
            state.apply(Action::PathMoved { from, to: to.clone() }, &w);
            state.docs[doc].lsp_open = true;
            let text = state.docs[doc].text.to_string();
            let dialog = state.win().dialog.as_ref().expect("the user is asked");
            assert_eq!(dialog.paths, [to.display().to_string()], "named by where it is now");
            assert!(dialog.buttons[dialog.default].action.is_none() && dialog.default == dialog.cancel);
            state.apply(Action::AnswerDialog(0), &w);
            let now = state.docs[doc].text.to_string();
            assert_eq!(now, if typed { text } else { format!("// {text}") });
        }
    }

    /// A rename that comes back as a file moving, and no more, is asked about
    /// again as a move, and what follows it was asked for already.
    #[test]
    fn a_renamed_module_takes_what_names_it_along() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].lsp_open = true;
        let path = state.docs[doc].path.clone().unwrap();
        let (from, to) = (path.with_file_name("gone-module.rs"), path.with_file_name("new-module.rs"));
        let rename = ask(&mut state, tab, Ask::Rename);
        let request = state.next_ask;
        state.apply(Action::LspReply { request: rename, reply: LspReply::Edits(vec![Fix::Moved { from: from.clone(), to: to.clone() }]) }, &w);
        assert_eq!(state.moves.len(), 1, "asked about as a move");
        let span = crate::workers::lsp::Span { line: 0, character: 0, end_line: 0, end_character: 0 };
        let fix = Fix::Edit { path: path.clone(), version: None, edits: vec![(span, "// ".into())] };
        let before = state.docs[doc].text.to_string();
        state.apply(Action::LspReply { request, reply: LspReply::Edits(vec![fix.clone()]) }, &w);
        assert_eq!(state.docs[doc].text.to_string(), before, "not before the file has moved");
        state.apply(Action::PathMoved { from: from.clone(), to: to.clone() }, &w);
        assert!(state.win().dialog.is_none());
        assert_eq!(state.docs[doc].text.to_string(), format!("// {before}"));

        // One that says what changes as well has said all of it.
        let rename = ask(&mut state, tab, Ask::Rename);
        let known = state.moves.len();
        state.apply(Action::LspReply { request: rename, reply: LspReply::Edits(vec![fix, Fix::Moved { from: to, to: from }]) }, &w);
        assert_eq!(state.moves.len(), known);
    }

    /// Asked for one kind of offer, the first of that kind is run without a
    /// list, and one of another kind is not.
    #[test]
    fn imports_are_organized_by_the_offer_that_does_it() {
        let (mut state, w, tab) = with_a_file();
        let offer = |kind: &str| crate::workers::lsp::CodeAction { title: "x".into(), kind: kind.into(), preferred: false, disabled: None };
        let request = ask(&mut state, tab, Ask::OrganizeImports);
        state.apply(Action::LspReply { request, reply: LspReply::Actions(vec![offer("quickfix"), offer("source.organizeImportsNot")]) }, &w);
        assert_eq!(state.win().status, "no imports to organize found");
        let request = ask(&mut state, tab, Ask::OrganizeImports);
        state.apply(Action::LspReply { request, reply: LspReply::Actions(vec![offer("quickfix"), offer("source.organizeImports.ruff")]) }, &w);
        assert!(state.win().palette.is_none());
        assert!(state.asks.values().any(|ask| matches!(ask.footing, Footing::Offer { answer, index: 1, .. } if answer == request)));
    }

    /// Where there is no definition there may be a link, and no more is said
    /// than that there was none where there is neither.
    #[test]
    fn a_place_with_no_definition_is_asked_for_its_link() {
        let (mut state, w, tab) = with_a_file();
        let request = ask(&mut state, tab, Ask::Definition);
        state.apply(Action::LspReply { request, reply: LspReply::Empty }, &w);
        let link = state.asks.iter().find(|(_, ask)| ask.kind == Ask::Link).map(|(id, _)| *id).expect("asked for a link");
        state.apply(Action::LspReply { request: link, reply: LspReply::Failed("does not".into()) }, &w);
        assert_eq!(state.win().status, "no definition found");
    }

    /// A server let go of is not one to ask: asking would start it again.
    #[test]
    fn a_retired_server_is_not_running() {
        let (mut state, w, _) = with_a_file();
        let (gone, kept) = (Some(PathBuf::from("/gone")), Some(PathBuf::from("/kept")));
        for root in [&gone, &kept] {
            let status = LspStatus::Running("rust-analyzer".into());
            state.apply(Action::LspStatusChanged { language: Language::Rust, root: root.clone(), status }, &w);
        }
        state.apply(Action::LspRetired(crate::workers::lsp::key_of(Language::Rust, &gone).unwrap()), &w);
        assert_eq!(state.lsp_status(Language::Rust, &gone), LspStatus::NotConfigured);
        assert!(matches!(state.lsp_status(Language::Rust, &kept), LspStatus::Running(_)));
    }

    /// What a server drew goes when the file leaves it, and what it says
    /// afterwards is not taken.
    #[test]
    fn a_file_that_leaves_its_server_keeps_nothing_of_it() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let path = state.docs[doc].path.clone().unwrap();
        state.docs[doc].language = Language::Rust;
        state.docs[doc].lsp_open = true;
        let request = ask(&mut state, tab, Ask::Hints);
        let hint = crate::workers::lsp::Hint { line: 0, character: 7, label: ": u8".into() };
        state.apply(Action::LspReply { request, reply: LspReply::Hints(vec![hint]) }, &w);
        assert!(!state.views[&tab].hints.is_empty());
        let epoch = state.decoration_epoch;
        state.withdraw(doc, &w);
        assert!(state.views[&tab].hints.is_empty() && state.decoration_epoch != epoch);
        let late = document::Diagnostic {
            said: Default::default(),
            line: 0,
            start_u16: 0,
            end_line: 0,
            end_u16: 2,
            severity: Severity::Error,
            message: "late".into(),
            source: None,
            unused: false,
            deprecated: false,
            related: Vec::new(),
            page: None,
        };
        state.apply(Action::Diagnostics { by: server(&state, doc), path: path.clone(), version: None, said: Default::default(), items: vec![late] }, &w);
        assert!(state.docs[doc].diagnostics.get().is_none_or(|items| items.is_empty()));

        // An announcement nobody took is made again by the next question.
        state.docs[doc].lsp_open = true;
        state.apply(Action::LspNotOpened(path), &w);
        assert!(!state.docs[doc].lsp_open);
    }

    /// A question put off is put again, but not for as long as it is put off.
    #[test]
    fn a_server_that_puts_hints_off_is_asked_so_many_times() {
        let (mut state, w, tab) = with_a_file();
        let mut asked = 0;
        for _ in 0..30 {
            let round = state.views[&tab].decorated.round;
            let request = ask(&mut state, tab, Ask::Hints);
            state.apply(Action::LspReply { request, reply: LspReply::AskAgain }, &w);
            asked += usize::from(state.views[&tab].decorated.round != round);
        }
        assert!((1..30).contains(&asked), "{asked}");
        // Asked along with it, and answered every time.
        let (mut state, w, tab) = with_a_file();
        for _ in 0..30 {
            for (kind, reply) in [(Ask::Tokens, LspReply::AskAgain), (Ask::Hints, LspReply::Hints(Vec::new()))] {
                let request = ask(&mut state, tab, kind);
                state.apply(Action::LspReply { request, reply }, &w);
            }
        }
        assert!(state.views[&tab].decorated.round < 30);
        let request = ask(&mut state, tab, Ask::Hints);
        state.apply(Action::LspReply { request, reply: LspReply::Hints(Vec::new()) }, &w);
        let round = state.views[&tab].decorated.round;
        let request = ask(&mut state, tab, Ask::Hints);
        state.apply(Action::LspReply { request, reply: LspReply::AskAgain }, &w);
        assert_ne!(state.views[&tab].decorated.round, round, "an answer starts the count over");
    }

    /// One file's edits being impossible leaves every file as it was.
    #[test]
    fn an_edit_across_files_is_made_whole_or_not_at_all() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        let path = state.docs[doc].path.clone().unwrap();
        let second = path.with_file_name("the-second-of-two.rs");
        let two = state.docs.insert(Document::new(Some(second.clone()), Rope::from_str("abcdef\n")));
        state.open_doc_tab(two);
        let was = state.docs[doc].text.to_string();
        let span = |a, b| crate::workers::lsp::Span { line: 0, character: a, end_line: 0, end_character: b };
        let fixes = |edits| {
            vec![
                Fix::Edit { path: path.clone(), version: None, edits: vec![(span(0, 2), "pub fn".into())] },
                Fix::Edit { path: second.clone(), version: None, edits },
            ]
        };
        let overlapping = vec![(span(0, 3), "x".into()), (span(2, 4), "y".into())];
        assert!(!state.apply_fixes(fixes(overlapping), &Footing::Alone, &w));
        assert_eq!(state.docs[doc].text.to_string(), was);
        assert!(state.win().status.contains("overlap"), "{:?}", state.win().status);
        state.docs[two].read_only = true;
        assert!(!state.apply_fixes(fixes(vec![(span(0, 3), "x".into())]), &Footing::Alone, &w));
        assert_eq!(state.docs[doc].text.to_string(), was);
        state.docs[two].read_only = false;
        assert!(state.apply_fixes(fixes(vec![(span(0, 3), "x".into())]), &Footing::Alone, &w));
        assert_eq!(state.docs[two].text.to_string(), "xdef\n");
    }

    /// A file named twice in one answer is edited once, every place read off the
    /// text the server had.
    #[test]
    fn a_file_named_twice_is_edited_once() {
        let (mut state, w, tab) = with_a_file();
        let doc = state.views[&tab].doc;
        state.docs[doc].text = Rope::from_str("abcdef\n");
        let path = state.docs[doc].path.clone().unwrap();
        let fix = |a, b, text: &str| {
            let span = crate::workers::lsp::Span { line: 0, character: a, end_line: 0, end_character: b };
            Fix::Edit { path: path.clone(), version: None, edits: vec![(span, text.into())] }
        };
        assert!(state.apply_fixes(vec![fix(0, 1, "long"), fix(3, 4, "X")], &Footing::Alone, &w));
        assert_eq!(state.docs[doc].text.to_string(), "longbcXef\n");
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "abcdef\n", "one step");
    }

    /// A file its server can be asked these things about.
    fn able_file(able: crate::workers::lsp::Abilities) -> (AppState, Workers, TabId, DocId) {
        let (mut state, w, tab) = with_a_file();
        let id = state.views[&tab].doc;
        state.docs[id].lsp_open = true;
        let (language, root) = (state.docs[id].language, state.docs[id].lsp_root.clone());
        state.apply(Action::LspAble { language, root, able: std::sync::Arc::new(able) }, &w);
        (state, w, tab, id)
    }

    fn asked(state: &AppState, kind: Ask) -> Option<u64> {
        state.asks.iter().find(|(_, ask)| ask.kind == kind).map(|(id, _)| *id)
    }

    fn at(line: usize, character: usize, end_line: usize, end_character: usize) -> crate::workers::lsp::Span {
        crate::workers::lsp::Span { line, character, end_line, end_character }
    }

    /// Everything a save asks for first is asked in its turn, and whichever way
    /// one of them ends the next is asked, down to the write.
    #[test]
    fn a_save_goes_through_its_steps_and_is_written() {
        let able = crate::workers::lsp::Abilities { fix_all: true, organize_imports: true, before_save: true, ..Default::default() };
        let (mut state, w, _, doc) = able_file(able);
        let path = state.docs[doc].path.clone().unwrap();
        state.format_settings = std::sync::Arc::new(crate::user::format::Format {
            fix_on_save: true,
            organize_imports_on_save: true,
            on_save: false,
            ..Default::default()
        });
        let was = state.docs[doc].text.to_string();
        state.apply(Action::Save { format: true }, &w);
        let request = asked(&state, Ask::FixAll).expect("the fixes first");
        assert!(asked(&state, Ask::OrganizeImports).is_none() && !state.is_saving(&path));
        state.apply(Action::LspReply { request, reply: LspReply::Failed("no".into()) }, &w);

        let request = asked(&state, Ask::OrganizeImports).expect("then the imports");
        let offer = crate::workers::lsp::CodeAction { title: "x".into(), kind: "source.organizeImports".into(), preferred: false, disabled: None };
        state.apply(Action::LspReply { request, reply: LspReply::Actions(vec![offer]) }, &w);
        let request = asked(&state, Ask::OrganizeImports).expect("the offer is run for the save");
        assert!(state.asks[&request].save);
        let fix = |text: &str| Fix::Edit { path: path.clone(), version: None, edits: vec![(at(0, 0, 0, 0), text.into())] };
        // Done on its own side, the text having changed under the question.
        assert!(state.apply_fixes(vec![fix("a")], &Footing::Alone, &w));
        state.apply(Action::LspReply { request, reply: LspReply::Done }, &w);

        let request = asked(&state, Ask::BeforeSave).expect("then its own changes");
        assert!(!state.is_saving(&path));
        state.apply(Action::LspReply { request, reply: LspReply::Edits(vec![fix("b")]) }, &w);
        assert!(state.is_saving(&path), "and then the write");
        assert_eq!(state.docs[doc].text.to_string(), format!("ba{was}"));

        // Asked for without any of it, there is none of it.
        let (mut state, w, _, doc) = able_file(crate::workers::lsp::Abilities { before_save: true, ..Default::default() });
        let path = state.docs[doc].path.clone().unwrap();
        state.apply(Action::Save { format: false }, &w);
        assert!(state.is_saving(&path) && state.asks.is_empty());
    }

    /// The other name of a tag is edited along with the one a caret is in, by
    /// every caret and in one step, down to a name that is gone.
    #[test]
    fn renaming_a_tag_renames_its_partner() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        state.apply(Action::Edit { tab, op: EditOp::Insert("<div a>x</div>\n<p>y</p>\n".into()) }, &w);
        let place = |state: &mut AppState, carets: &[(usize, usize)]| {
            let carets = carets.iter().enumerate().map(|(i, (anchor, cursor))| Caret { anchor: *anchor, cursor: *cursor, goal_col: None, primary: i == 0 });
            state.views.get_mut(&tab).unwrap().set_carets(carets.collect());
        };
        let edit = |state: &mut AppState, op: EditOp| {
            state.apply(Action::Edit { tab, op }, &w);
            state.docs[doc].text.to_string()
        };
        place(&mut state, &[(4, 4), (17, 17)]);
        assert_eq!(edit(&mut state, EditOp::Insert("s".into())), "<divs a>x</divs>\n<ps>y</ps>\n");
        let cursors: Vec<usize> = state.views[&tab].carets().iter().map(|caret| caret.cursor).collect();
        assert_eq!(cursors, [5, 20], "the carets are still the two there were");

        // Emptied, and typed again.
        place(&mut state, &[(5, 5)]);
        for _ in 0..4 {
            edit(&mut state, EditOp::Backspace);
        }
        assert_eq!(state.docs[doc].text.to_string(), "< a>x</>\n<ps>y</ps>\n");
        assert_eq!(edit(&mut state, EditOp::Backspace), " a>x</>\n<ps>y</ps>\n", "past the name it is one edit");
        state.apply(Action::Undo { tab }, &w);
        let text = state.docs[doc].text.to_string();
        assert!(text.starts_with("<divs a>x</divs>") || text.starts_with("< a>x</>"), "{text}");

        // From the closing one, over a selection, and not where it is off.
        state.apply(Action::NewFile, &w);
        let tab = state.active_tab_id().unwrap();
        let doc = state.view(tab).unwrap().doc;
        state.apply(Action::Edit { tab, op: EditOp::Insert("<b>x</b>".into()) }, &w);
        let over = |state: &mut AppState, from, to, text: &str| {
            state.views.get_mut(&tab).unwrap().set_carets(vec![Caret { anchor: from, cursor: to, goal_col: None, primary: true }]);
            state.apply(Action::Edit { tab, op: EditOp::Insert(text.into()) }, &w);
            state.docs[doc].text.to_string()
        };
        assert_eq!(over(&mut state, 6, 7, "em"), "<em>x</em>");
        assert_eq!(over(&mut state, 3, 3, " "), "<em >x</em>", "an attribute is not the name");
        // One of two carets in the name would take the bracket along.
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret { anchor: 1, cursor: 1, goal_col: None, primary: true }, Caret { anchor: 3, cursor: 3, goal_col: None, primary: false }]);
        state.apply(Action::Edit { tab, op: EditOp::Backspace }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "e >x</em>");
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "<em >x</em>");
        state.settings_mut().rename_tags = false;
        assert_eq!(over(&mut state, 3, 3, "s"), "<ems >x</em>");
    }

    /// The first step outwards asks once and the rest walk what was said; a
    /// server with nothing to say leaves the text to answer.
    #[test]
    fn a_selection_grows_by_what_the_server_says_holds_it() {
        let able = crate::workers::lsp::Abilities { widen: true, ..Default::default() };
        let (mut state, w, tab, doc) = able_file(able);
        state.apply(Action::SelectAll { tab }, &w);
        state.apply(Action::Edit { tab, op: EditOp::Insert("aa + bb + cc\n".into()) }, &w);
        state.docs[doc].lsp_open = true;
        state.asks.clear();
        let one = |cursor| vec![Caret { anchor: cursor, cursor, goal_col: None, primary: true }];
        state.views.get_mut(&tab).unwrap().set_carets(one(1));
        let selected = |state: &AppState| state.views[&tab].carets()[0].range();
        state.apply(Action::ExpandSelection(tab), &w);
        assert_eq!(selected(&state), (1, 1), "the server is asked first");
        let request = asked(&state, Ask::Widen).expect("asked");
        state.apply(Action::LspReply { request, reply: LspReply::Holding(vec![at(0, 0, 0, 2), at(0, 0, 0, 7)]) }, &w);
        assert_eq!(selected(&state), (0, 2));
        state.apply(Action::ExpandSelection(tab), &w);
        assert_eq!(selected(&state), (0, 7), "no second question");
        assert!(asked(&state, Ask::Widen).is_none());

        // Pressed twice before the answer, both presses count.
        state.views.get_mut(&tab).unwrap().set_carets(one(6));
        state.apply(Action::ExpandSelection(tab), &w);
        state.apply(Action::ExpandSelection(tab), &w);
        assert_eq!(selected(&state), (0, 12), "{:?}", state.views[&tab].carets());
        assert!(state.asks.is_empty());
    }

    /// What a server says of the whole file moves with the text until it says
    /// otherwise.
    #[test]
    fn blocks_and_colors_move_with_the_text() {
        let (mut state, w, tab, doc) = able_file(Default::default());
        state.apply(Action::SelectAll { tab }, &w);
        state.apply(Action::Edit { tab, op: EditOp::Insert("use a;\nuse b;\nuse c;\nred = blue\n".into()) }, &w);
        let file = state.docs.get_mut(doc).unwrap();
        file.blocks = vec![(0, 2)];
        let tint = |start, end| document::Tint { start, end, rgba: [1, 2, 3, 255] };
        file.tints = vec![tint(21, 24), tint(27, 31)];
        let caret = |state: &mut AppState, cursor| {
            state.views.get_mut(&tab).unwrap().set_carets(vec![Caret { anchor: cursor, cursor, goal_col: None, primary: true }]);
        };
        caret(&mut state, 0);
        state.apply(Action::Edit { tab, op: EditOp::Insert("//\n".into()) }, &w);
        assert!(!state.docs[doc].heads_block(1) || state.docs[doc].blocks == [(1, 3)], "{:?}", state.docs[doc].blocks);
        assert_eq!(state.docs[doc].tints, [tint(24, 27), tint(30, 34)]);
        caret(&mut state, 31);
        state.apply(Action::Edit { tab, op: EditOp::Insert("x".into()) }, &w);
        assert_eq!(state.docs[doc].tints, [tint(24, 27)], "the one typed in is another colour now");

        // Indentation says nothing folds here, and the server does.
        state.docs[doc].blocks = vec![(1, 3)];
        caret(&mut state, 12);
        state.apply(Action::Fold { tab, at: None, how: tab::FoldOp::Toggle }, &w);
        assert_eq!(state.views[&tab].folds.fold_at(1), Some(3));
    }

    /// A block only its scopes know, as under a heading, folds once the colourer
    /// has said where it ends, unless the text has changed meanwhile.
    #[test]
    fn a_block_known_by_its_scopes_folds_when_its_end_is_found() {
        let (mut state, w, tab, doc) = able_file(Default::default());
        state.apply(Action::SelectAll { tab }, &w);
        state.apply(Action::Edit { tab, op: EditOp::Insert("# a\n\ntext\n\n# b\n".into()) }, &w);
        let version = state.docs[doc].version;
        use crate::syntax::HighlightMap;
        let map = HighlightMap { lines: vec![Box::from([]); 6], heads: vec![0], ..HighlightMap::default() };
        state.apply(Action::Highlights { doc, version, syntax: None, rules: None, map, done: true }, &w);
        assert!(state.docs[doc].heads_block(0) && !state.docs[doc].heads_block(4));

        state.apply(Action::Fold { tab, at: Some(0), how: tab::FoldOp::Toggle }, &w);
        assert_eq!(state.views[&tab].folds.fold_at(0), None, "asked for");
        let found = |version| Action::BlocksFound { doc, version, view: tab, blocks: vec![(0, 2)] };
        state.apply(found(version - 1), &w);
        assert_eq!(state.views[&tab].folds.fold_at(0), None);
        state.apply(found(version), &w);
        assert_eq!(state.views[&tab].folds.fold_at(0), Some(2));
        state.apply(Action::Fold { tab, at: Some(0), how: tab::FoldOp::Toggle }, &w);
        assert_eq!(state.views[&tab].folds.fold_at(0), None);
    }

    /// What the indentation cuts short waits for the scopes; a bracket nobody
    /// closed, which they take to the end of the file, folds as it is indented.
    #[test]
    fn a_block_cut_by_the_margin_folds_to_its_bracket() {
        let folded = |text: &str, end| {
            let (mut state, w, tab, doc) = able_file(Default::default());
            state.apply(Action::SelectAll { tab }, &w);
            state.apply(Action::Edit { tab, op: EditOp::Insert(text.into()) }, &w);
            let version = state.docs[doc].version;
            let map = crate::syntax::HighlightMap { heads: vec![0], ..Default::default() };
            state.apply(Action::Highlights { doc, version, syntax: None, rules: None, map, done: true }, &w);
            state.apply(Action::Fold { tab, at: Some(0), how: tab::FoldOp::Fold }, &w);
            assert_eq!(state.views[&tab].folds.fold_at(0), None, "asked for");
            state.apply(Action::BlocksFound { doc, version, view: tab, blocks: vec![(0, end)] }, &w);
            state.views[&tab].folds.fold_at(0)
        };
        assert_eq!(folded("f() {\n    s = `\ntext\n`;\n    g();\n}\n", 4), Some(4));
        assert_eq!(folded("f({\n    a: 1\n\nlet x = 1;\ny();\n", 4), Some(1));
    }

    /// The row rested on is asked about once, and what is said is kept with
    /// the list it is in.
    #[test]
    fn a_completion_is_described_once() {
        let (mut state, w, tab, doc) = able_file(Default::default());
        let caret = state.views[&tab].cursor();
        let request = complete(&mut state, tab, caret);
        let row = |index| crate::workers::lsp::Completion { index, resolvable: index == 1, ..completion("name", "name") };
        state.apply(Action::LspReply { request, reply: LspReply::Completions { items: vec![row(0), row(1)], incomplete: false, commits: None } }, &w);
        assert!(state.docs[doc].lsp_open);
        state.apply(Action::DescribeCompletion { view: tab, index: 0 }, &w);
        assert!(asked(&state, Ask::Describe).is_none(), "nothing more is known of it");
        state.apply(Action::DescribeCompletion { view: tab, index: 1 }, &w);
        let request = asked(&state, Ask::Describe).expect("asked");
        state.apply(Action::LspReply { request, reply: LspReply::Described("```\nfn name()\n```\n\nWhat it does.".into()) }, &w);
        let described = &state.completions().expect("still up").described;
        assert!(described[&0].is_none());
        let page = described[&1].expect("a page");
        assert!(state.is_popup(page), "drawn as one, and never the keyboard's");
        assert_eq!(state.focus(), Some(tab));
        assert!(described[&1].is_some_and(|page| { let said = state.doc_of(page).unwrap().text.to_string(); said.contains("fn name()") && said.contains("What it does.") }));
    }
    
    /// A word in a completion's page is asked about as one in a hover is, down
    /// to what the language itself declares, and what is selected there is what
    /// a copy takes.
    #[test]
    fn a_completions_page_is_hovered_and_copied_from() {
        use crate::keymap::command::{Command, Target};
        let (mut state, w, tab, _) = able_file(Default::default());
        let caret = state.views[&tab].cursor();
        let request = complete(&mut state, tab, caret);
        let row = |index| crate::workers::lsp::Completion { index, resolvable: true, ..completion("name", "name") };
        state.apply(Action::LspReply { request, reply: LspReply::Completions { items: vec![row(0), row(1)], incomplete: false, commits: None } }, &w);
        state.apply(Action::DescribeCompletion { view: tab, index: 0 }, &w);
        let request = asked(&state, Ask::Describe).expect("asked");
        state.apply(Action::LspReply { request, reply: LspReply::Described("```\nfn name(): Promise<any>\n```".into()) }, &w);
        let page = state.completions().and_then(|list| list.page()).expect("a page");
        let text = state.doc_of(page).unwrap().text.to_string();
        let at = text[..text.find("Promise").unwrap()].chars().count();

        state.apply(Action::LspQuery { view: page, kind: Ask::Hover, at: Some(at + 2), auto: true }, &w);
        let (request, chase) = chasing(&state, Ask::Named);
        assert_eq!(chase.word, "Promise");
        state.apply(Action::LspReply { request, reply: LspReply::Empty }, &w);
        let (request, _) = chasing(&state, Ask::Named);
        let lib = crate::testing::temp_path("lib.es5.d.ts");
        state.apply(Action::LspReply { request, reply: LspReply::Builtins(vec![lib.clone()]) }, &w);
        let read = *state.chases.keys().next().expect("the file is read");
        state.apply(Action::WordLocated { request: read, path: lib, at: Some((4, 10)) }, &w);
        let request = asked(&state, Ask::Hover).expect("asked where it is declared");
        state.apply(Action::LspReply { request, reply: LspReply::Hover("what a promise is".into()) }, &w);
        let popup = state.popup_for(page).expect("a popup off the page").id;
        state.apply(Action::PinPopup { view: popup }, &w);
        assert!(state.is_transient(popup) && state.completions().is_some(), "the list keeps the keyboard");

        let copied = |state: &AppState, view, pos| match Command::Copy.to_action_for(state, &Target::Char { view, pos }) {
            Some(Action::CopyText(text)) => Some(text),
            _ => None,
        };
        assert_eq!(copied(&state, page, at).as_deref(), Some("Promise"), "the word pointed at");
        assert!(state.selected_aside().is_none());
        state.views.get_mut(&page).unwrap().set_cursor(0, false);
        state.views.get_mut(&page).unwrap().set_cursor(7, true);
        let selected: String = text.chars().take(7).collect();
        assert_eq!(copied(&state, page, at), Some(selected.clone()));
        assert_eq!(state.selected_aside(), Some(selected), "for the chord");
        assert!(copied(&state, tab, 0).is_none(), "the text being typed in copies as ever");

        state.apply(Action::MoveCompletion { by: 1 }, &w);
        assert!(state.win().popups.is_empty(), "another row has another page");
        state.apply(Action::CloseCompletion, &w);
        assert!(state.view(popup).is_none() && state.view(page).is_none());
        state.apply(Action::WordUndeclared { request: 99 }, &w);
    }

    /// The pages about a list's rows are views nobody else holds: they go with
    /// the list, however it goes.
    #[test]
    fn what_is_said_of_a_row_goes_with_its_list() {
        let (mut state, w, tab, _) = able_file(Default::default());
        let (views, docs) = (state.views.len(), state.docs.len());
        for close in [Action::CloseCompletion, Action::AcceptCompletion { index: None }, Action::CloseView(tab)] {
            let at = state.views[&tab].cursor();
            let request = complete(&mut state, tab, at);
            let row = crate::workers::lsp::Completion { resolvable: true, ..completion("name", "name") };
            state.apply(Action::LspReply { request, reply: LspReply::Completions { items: vec![row], incomplete: false, commits: None } }, &w);
            state.apply(Action::DescribeCompletion { view: tab, index: 0 }, &w);
            let request = asked(&state, Ask::Describe).expect("asked");
            state.apply(Action::LspReply { request, reply: LspReply::Described("What it does.".into()) }, &w);
            assert_eq!((state.views.len(), state.docs.len()), (views + 1, docs + 1));
            let page = state.completions().and_then(|list| list.page()).expect("a page");
            state.apply(close, &w);
            assert!(state.view(page).is_none());
            assert!(state.docs.values().all(|doc| !doc.text.to_string().contains("What it does.")));
        }
    }

    /// A character the server says ends a name takes the row and is typed after
    /// it, at every caret, where that was asked for and some name was typed.
    #[test]
    fn a_character_that_ends_a_name_accepts_it() {
        let run = |on: bool, typed: &str, insert: &str, start: usize, carets: usize| {
            let able = crate::workers::lsp::Abilities { commit: vec!['.', '('], ..Default::default() };
            let (mut state, w, tab, doc) = able_file(able);
            state.lsp_settings = std::sync::Arc::new(crate::user::lsp::Lsp { complete_on_characters: on, ..(*state.lsp_settings).clone() });
            state.apply(Action::SelectAll { tab }, &w);
            state.apply(Action::Edit { tab, op: EditOp::Insert("do\ndo\n".into()) }, &w);
            let all = [2, 5].into_iter().take(carets).enumerate();
            let all = all.map(|(at, cursor)| Caret { anchor: cursor, cursor, goal_col: None, primary: at == 0 }).collect();
            state.views.get_mut(&tab).unwrap().set_carets(all);
            let request = complete(&mut state, tab, 2);
            let row = crate::workers::lsp::Completion { over: Some(replaced(start, 2)), ..completion("document", insert) };
            state.apply(Action::LspReply { request, reply: LspReply::Completions { items: vec![row], incomplete: false, commits: None } }, &w);
            assert!(state.completions().is_some());
            state.apply(Action::Edit { tab, op: EditOp::Insert(typed.into()) }, &w);
            state.docs[doc].text.to_string()
        };
        assert_eq!(run(true, ".", "document", 0, 1), "document.\ndo\n");
        assert_eq!(run(true, ".", "document", 0, 2), "document.\ndocument.\n");
        assert_eq!(run(false, ".", "document", 0, 1), "do.\ndo\n", "only where it was asked for");
        assert_eq!(run(true, ";", "document", 0, 1), "do;\ndo\n", "only what the server named");
        assert_eq!(run(true, ".", "document", 2, 1), "do.\ndo\n", "nothing of the name is typed");
        assert_eq!(run(true, "(", "document(${1:x})", 0, 1), "document(x)\ndo\n", "one that brings its own");
        assert_eq!(run(true, ".", "document(${1:x})", 0, 1), "document(x).\ndo\n", "after all of it");
    }

    /// A colour only the server knows opens the wheel, is written the way the
    /// server says, and is asked about once at a time.
    #[test]
    fn a_colour_only_the_server_knows_is_picked() {
        let (mut state, w, tab, doc) = able_file(Default::default());
        state.apply(Action::SelectAll { tab }, &w);
        state.apply(Action::Edit { tab, op: EditOp::Insert("x = Color(1, 2, 3)\n".into()) }, &w);
        state.docs.get_mut(doc).unwrap().tints = vec![document::Tint { start: 4, end: 18, rgba: [1, 2, 3, 255] }];
        state.apply(Action::PickColor { view: tab, at: 6, pointer: None }, &w);
        assert!(matches!(state.win().picker, Some(crate::state::popup::ColorPick { target: PickTarget::Text { start: 4, end: 18, notation: None, .. }, .. })));

        state.apply(Action::ColorPicked { rgba: [9, 9, 9, 255] }, &w);
        let first = asked(&state, Ask::Spell).expect("asked");
        state.apply(Action::ColorPicked { rgba: [10, 10, 10, 255] }, &w);
        assert_eq!(state.asks.values().filter(|ask| ask.kind == Ask::Spell).count(), 1);
        state.apply(Action::LspReply { request: first, reply: LspReply::Spelled(vec!["#090909".into(), "Color(9, 9, 9)".into()]) }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "x = Color(9, 9, 9)\n", "the way it was written");
        let second = asked(&state, Ask::Spell).expect("it has turned since");
        state.apply(Action::LspReply { request: second, reply: LspReply::Spelled(vec!["Color(10, 10, 10)".into()]) }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "x = Color(10, 10, 10)\n");
        assert!(asked(&state, Ask::Spell).is_none());
        state.apply(Action::Undo { tab }, &w);
        assert_eq!(state.docs[doc].text.to_string(), "x = Color(1, 2, 3)\n", "one drag, one undo");
    }

    /// What named a deleted file is offered to be changed once it is gone, and
    /// nothing is asked about the file itself.
    #[test]
    fn what_refers_to_a_deleted_file_is_offered_once_it_is_gone() {
        let (mut state, w, _, doc) = able_file(Default::default());
        let here = state.docs[doc].path.clone().unwrap();
        let gone = here.with_file_name("not-there.rs");
        let fix = |path: &PathBuf| Fix::Edit { path: path.clone(), version: None, edits: vec![(at(0, 0, 0, 0), "y".into())] };
        for about in [&gone, &here] {
            state.apply(Action::TrashPaths(vec![gone.clone()]), &w);
            let request = state.moves.last().expect("held").request;
            state.apply(Action::LspReply { request, reply: LspReply::Edits(vec![fix(about)]) }, &w);
            assert!(state.win().dialog.is_none(), "it is still there");
            state.apply(Action::PathsDeleted(vec![gone.clone()]), &w);
            assert_eq!(state.win().dialog.is_some(), about == &here);
        }
        assert!(state.win().dialog.as_ref().unwrap().message.contains("not-there.rs is gone"));
    }

    /// The wheel closed while the server is still being asked leaves the colour
    /// it was last on, and the whole sitting is one undo.
    #[test]
    fn closing_the_wheel_keeps_the_last_colour() {
        for turned in [false, true] {
            let (mut state, w, tab, doc) = able_file(Default::default());
            state.apply(Action::SelectAll { tab }, &w);
            state.apply(Action::Edit { tab, op: EditOp::Insert("x = Color(1)\n".into()) }, &w);
            state.docs.get_mut(doc).unwrap().tints = vec![document::Tint { start: 4, end: 12, rgba: [1, 0, 0, 255] }];
            state.apply(Action::PickColor { view: tab, at: 6, pointer: None }, &w);
            state.apply(Action::ColorPicked { rgba: [2, 0, 0, 255] }, &w);
            if turned {
                state.apply(Action::ColorPicked { rgba: [3, 0, 0, 255] }, &w);
            }
            state.apply(Action::ClosePicker, &w);
            assert!(state.win().picker.is_none());
            for red in 2..=2 + usize::from(turned) {
                let request = asked(&state, Ask::Spell).expect("still wanted");
                state.apply(Action::LspReply { request, reply: LspReply::Spelled(vec![format!("Color({red})")]) }, &w);
                assert_eq!(state.docs[doc].text.to_string(), format!("x = Color({red})\n"));
            }
            assert!(asked(&state, Ask::Spell).is_none() && state.win().picker.is_none());
            state.apply(Action::Undo { tab }, &w);
            assert_eq!(state.docs[doc].text.to_string(), "x = Color(1)\n");
        }
    }

    /// The project is looked through where its server can, once at a time, and
    /// what an earlier look found goes when a new one starts or a file changes.
    #[test]
    fn a_project_is_checked_when_asked() {
        use crate::keymap::command::{Command, Target};
        use crate::workers::lsp::{Checking, Ended};
        let (mut state, w, tab, doc) = able_file(Default::default());
        let command = |state: &AppState| Command::CheckProject.to_action_for(state, &Target::None);
        assert!(command(&state).is_none(), "its server only knows open files");
        let root = Some(crate::testing::temp_root().to_path_buf());
        state.docs[doc].lsp_root = root.clone();
        let able = crate::workers::lsp::Abilities { check: true, ..Default::default() };
        let language = state.docs[doc].language;
        state.apply(Action::LspAble { language, root, able: std::sync::Arc::new(able) }, &w);
        assert_eq!(state.checks_project(tab), Some(false));
        assert!(matches!(command(&state), Some(Action::CheckProject { .. })));

        let by = server(&state, doc);
        let tell = |state: &mut AppState, checking| state.apply(Action::ProjectChecked { by: by.clone(), checking }, &w);
        let other = crate::testing::temp_root().join("not-open.rs");
        let found = |state: &mut AppState| {
            let error = document::Diagnostic {
                said: Default::default(), line: 0, start_u16: 0, end_line: 0, end_u16: 1, severity: document::Severity::Error,
                message: "no".into(), source: None, unused: false, deprecated: false, related: Vec::new(), page: None,
            };
            state.apply(Action::Diagnostics { by: by.clone(), path: other.clone(), version: None, said: document::Channel::Pushed, items: vec![error] }, &w);
        };
        tell(&mut state, Checking::Began);
        assert_eq!(state.checks_project(tab), Some(true));
        found(&mut state);
        tell(&mut state, Checking::Over(Ended::Whole { missed: 0 }));
        assert_eq!(state.win().status, "checked the whole project: 1 error, 0 warnings");
        assert_eq!(state.checks_project(tab), Some(false));
        tell(&mut state, Checking::Began);
        assert!(state.elsewhere.is_empty(), "that was then");
        found(&mut state);
        state.apply(Action::FsChanged(vec![(other.clone(), crate::workers::lsp::Touch::Changed)]), &w);
        assert!(state.elsewhere.is_empty(), "nobody says more of a file that has changed since");
    }

/// The icon follows `colors.json`, once the colour has stopped moving.
#[test]
fn the_icon_follows_the_colour_once_it_settles() {
    let (w, rx) = Workers::new();
    let mut state = AppState::default();
    let draw = |state: &mut AppState| {
        state.sync_icon(&w);
        while state.icon_drawing {
            let action = rx.recv_timeout(std::time::Duration::from_secs(10)).expect("the icon is drawn");
            state.apply(action, &w);
        }
    };
    draw(&mut state);
    let before = state.app_icon();
    state.theme.colors_mut(Shade::Dark).icon = egui::Color32::from_rgb(0x10, 0x80, 0x40);
    state.sync_settings(&w);
    draw(&mut state);
    assert!(std::sync::Arc::ptr_eq(&before, &state.app_icon()), "still being dragged");
    state.colors_touched = Default::default();
    draw(&mut state);
    assert_ne!(before.rgba, state.app_icon().rgba);
}

/// Each look has window colors and a scheme of its own, and every way of
/// changing one changes the one that is worn.
#[test]
fn the_light_look_has_answers_of_its_own() {
    use crate::user::colors::Colors;
    use crate::user::settings::Appearance;
    let (w, _rx) = Workers::new();
    let mut state = AppState::default();
    let dark = Settings::default().color_scheme;
    let worn = |state: &mut AppState| {
        state.sync_appearance();
        (state.theme().shade, state.scheme_wanted.take().map(|(name, _)| name))
    };
    assert_eq!(worn(&mut state), (Shade::Dark, None));
    let key = state.style_key();

    state.apply(Action::SetAppearance(Appearance::Light), &w);
    assert_eq!(worn(&mut state), (Shade::Light, Some(Settings::default().color_scheme_light)));
    assert_ne!(state.style_key(), key, "egui's own parts are dressed again");
    assert_eq!(state.theme().bg, Colors::built_in(Shade::Light).bg);
    assert_eq!(worn(&mut state), (Shade::Light, None), "once");

    // A scheme picked now is the light one's.
    state.apply(Action::SetColorScheme("GitHub".into()), &w);
    assert_eq!(state.settings().color_scheme_light, "GitHub");
    assert_eq!(state.settings().color_scheme, dark);

    // A colour picked for the look not worn waits for it.
    let red = egui::Color32::from_rgb(255, 0, 0);
    let pick = Action::SetSetting { group: SettingsGroup::Colors(Shade::Dark), name: "text".into(), value: serde_json::json!("#ff0000") };
    state.apply(pick, &w);
    assert_ne!(state.theme().text, red);
    state.sync_settings(&w);
    assert_eq!(state.unwritten().1, [Shade::Dark], "only its file is written");
    state.apply(Action::SetAppearance(Appearance::Dark), &w);
    assert_eq!(worn(&mut state), (Shade::Dark, Some(dark)));
    assert_eq!(state.theme().text, red);
}

/// Following the desktop is following what it last said, and one that says
/// nothing is dark.
#[test]
fn the_desktop_decides_only_when_asked_to() {
    use crate::user::settings::Appearance;
    let (w, _rx) = Workers::new();
    let mut state = AppState::default();
    let mut worn = |appearance, said| {
        state.apply(Action::SetAppearance(appearance), &w);
        state.apply(Action::SystemAppearance(said), &w);
        state.sync_appearance();
        state.theme().shade
    };
    for (appearance, said, shade) in [
        (Appearance::System, None, Shade::Dark),
        (Appearance::System, Some(true), Shade::Light),
        (Appearance::System, Some(false), Shade::Dark),
        (Appearance::Dark, Some(true), Shade::Dark),
        (Appearance::Light, Some(false), Shade::Light),
        (Appearance::System, None, Shade::Dark),
    ] {
        assert_eq!(worn(appearance, said), shade, "{appearance:?} {said:?}");
    }
}

/// A list answers the palette that asked for it, and no other.
#[test]
fn a_list_of_fonts_opens_on_the_one_in_use() {
    use crate::state::palette::{Kind, Value};
    let (w, _rx) = Workers::new();
    let mut state = AppState::default();
    let families = || Action::FontsListed(vec!["Alpha".into(), "Beta".into()]);
    state.apply(families(), &w);
    assert!(state.win().palette.is_none(), "nobody asked");

    state.apply(Action::OpenPalette(Kind::Font), &w);
    state.apply(Action::SchemesListed(Vec::new()), &w);
    assert!(state.win().palette.is_none(), "that is another list");
    state.settings_mut().font = "beta".into();
    state.apply(families(), &w);
    let rows = |state: &AppState| state.win().palette.as_ref().unwrap().rows().iter().map(|row| match &row.value {
        Value::Font(name) => name.clone(),
        _ => panic!("only fonts are offered"),
    }).collect::<Vec<_>>();
    assert_eq!(rows(&state), ["", "Alpha", "Beta"]);
    assert_eq!(state.win().palette.as_ref().unwrap().selected, 2);

    // A file set by hand is offered too, so Enter at once changes nothing.
    state.settings_mut().font = "Mine.ttf".into();
    state.apply(Action::OpenPalette(Kind::Font), &w);
    state.apply(families(), &w);
    assert_eq!(rows(&state)[1], "Mine.ttf");
    assert_eq!(state.win().palette.as_ref().unwrap().selected, 1);
    state.apply(Action::SetFont("Alpha".into()), &w);
    assert_eq!(state.settings().font, "Alpha");
    assert!(state.win().palette.is_none());
}

/// The names on screen are looked for once, and again when files come or go.
#[test]
fn the_names_on_screen_are_known_until_files_come_or_go() {
    use crate::workers::lsp::Touch;
    let (w, rx) = Workers::new();
    let mut state = AppState::default();
    let here = crate::testing::temp_path("names.txt");
    let other = here.with_file_name("named-later.txt");
    std::fs::write(&here, "x").unwrap();
    let doc = state.docs.insert(Document::new(Some(here.clone()), Rope::from_str("names.txt named-later.txt")));
    state.open_doc_tab(doc);
    let view = state.active_tab_id().unwrap();
    let spelled = here.file_name().unwrap().to_str().unwrap().to_string();
    let names = [spelled.as_str(), "named-later.txt"];
    let names_there = |state: &AppState| names.map(|name| state.views[&view].names.is_there(name));
    let look = |state: &mut AppState| {
        let names = state.unanswered_names(view, names.into_iter());
        assert_eq!(names.len(), 2, "nobody has said");
        state.apply(Action::AskNames { view, names }, &w);
        assert!(state.unanswered_names(view, ["third.txt"].into_iter()).is_empty(), "one question at a time");
        while state.asking_names.contains(&view) {
            state.apply(rx.recv_timeout(std::time::Duration::from_secs(10)).expect("an answer"), &w);
        }
        names_there(state)
    };

    assert_eq!(look(&mut state), [true, false]);
    assert!(state.unanswered_names(view, names.into_iter()).is_empty(), "answered");

    std::fs::write(&other, "x").unwrap();
    state.apply(Action::FsChanged(vec![(here.clone(), Touch::Changed)]), &w);
    assert!(state.unanswered_names(view, names.into_iter()).is_empty(), "written to is still there");
    state.apply(Action::FsChanged(vec![(other.clone(), Touch::Created)]), &w);
    assert_eq!(names_there(&state), [true, false], "what is known stays drawn meanwhile");
    assert_eq!(look(&mut state), [true, true]);
}

/// On in one language and off again, written only where it differs.
#[test]
fn a_language_can_have_its_headers_pinned_or_not() {
    let (w, _rx) = Workers::new();
    let mut state = AppState::default();
    let pinned = |state: &AppState, syntax: &str| session::ViewPrefs::default().sticky_headers(state.settings(), Some(syntax));
    assert!(!pinned(&state, "Markdown"));
    state.apply(Action::ToggleSyntaxStickyHeaders("Markdown".into()), &w);
    assert!(pinned(&state, "Markdown"));
    assert!(!state.settings().view_by_syntax.contains_key("Markdown"), "it agrees with the settings");
    state.apply(Action::ToggleSyntaxStickyHeaders("Rust".into()), &w);
    assert!(!pinned(&state, "Rust") && pinned(&state, "Python"));
}

    #[test]
    fn a_word_keeps_its_apostrophe_and_its_accents_in_title_case() {
        assert_eq!(recase("don't l'eau 'fig' o’clock cafe\u{301}s a-b", Case::Title), "Don't L'eau 'Fig' O’clock Cafe\u{301}s A-B");
    }

    /// To the next stop of the screen, past what is wider than a character.
    #[test]
    fn a_tab_reaches_the_next_stop_past_wide_characters() {
        assert_eq!(at_carets("  x\n\tab", &[(7, 7)], EditOp::Indent).0, "  x\n\tab  ");
        assert_eq!(at_carets("  x\n中a", &[(6, 6)], EditOp::Indent).0, "  x\n中a ");
    }

    #[test]
    fn converting_what_is_selected_leaves_the_other_lines() {
        let text = "\ta\n\tb\n\tc\n\td\n";
        let convert = |carets: &[(usize, usize)]| at_carets(text, carets, EditOp::ConvertIndent { tabs: false }).0;
        assert_eq!(convert(&[(4, 9)]), "\ta\n    b\n    c\n\td\n");
        assert_eq!(convert(&[(3, 6), (9, 10)]), "\ta\n    b\n\tc\n    d\n");
        assert_eq!(convert(&[(3, 3)]), "    a\n    b\n    c\n    d\n");
    }

    /// The ones added grow the way the one selected does.
    #[test]
    fn occurrences_have_their_caret_where_the_first_has_it() {
        for (anchor, cursor) in [(0, 3), (3, 0)] {
            for mode in [Occurrence::Next, Occurrence::All] {
                let (mut state, w, tab) = holding("fig fig");
                state.views.get_mut(&tab).unwrap().set_carets(vec![Caret { anchor, ..Caret::at(cursor) }]);
                state.apply(Action::SelectOccurrence { tab, mode }, &w);
                let carets: Vec<_> = state.views[&tab].carets().iter().map(|c| (c.anchor, c.cursor)).collect();
                assert_eq!(carets, [(anchor, cursor), (anchor + 4, cursor + 4)]);
            }
        }
    }

    #[test]
    fn whole_lines_split_into_a_caret_on_each_of_them() {
        let (mut state, w, tab) = holding("fig\npear\nplum\n");
        state.views.get_mut(&tab).unwrap().set_carets(vec![Caret { anchor: 0, ..Caret::at(9) }]);
        state.apply(Action::SplitIntoLines { tab }, &w);
        let carets: Vec<_> = state.views[&tab].carets().iter().map(|c| c.cursor).collect();
        assert_eq!(carets, [3, 8]);
        assert!(state.views[&tab].primary().cursor == 8);
    }

    /// Blanks at the very end are no line to give a break to.
    #[test]
    fn a_last_line_of_blanks_is_saved_as_none() {
        for (text, wanted) in [("fig\n  ", "fig\n"), ("fig  ", "fig\n"), ("  ", ""), ("fig\r\n\t", "fig\r\n"), ("fig", "fig\n")] {
            let (mut state, w, tab) = holding(text);
            let doc = state.views[&tab].doc;
            state.docs[doc].touched = document::Touched::All;
            state.tidy_for_save(tab, doc, &w);
            assert_eq!(state.docs[doc].text.to_string(), wanted, "{text:?}");
        }
    }

    /// Whatever is in the strip by then, and the others keep their order.
    #[test]
    fn a_tab_reopened_goes_where_it_was() {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let load = |state: &mut AppState, name: &str| state.apply(Action::FileLoaded { path: Path::new("/fruit").join(name), text: "x\n".into(), disk: Some(1) }, &w);
        for name in ["a", "b", "c", "d"] {
            load(&mut state, name);
        }
        let names = |state: &AppState| state.win().tabs.iter().map(|tab| state.doc_of(tab.id).unwrap().title()).collect::<String>();
        assert_eq!(names(&state), "abcd");
        state.apply(Action::CloseTab(0), &w);
        state.apply(Action::CloseTab(1), &w);
        assert_eq!(names(&state), "bd");
        for (name, wanted) in [("c", "bcd"), ("a", "abcd")] {
            state.apply(Action::SelectTab(1), &w);
            state.apply(Action::ReopenClosedTab, &w);
            load(&mut state, name);
            assert_eq!(names(&state), wanted);
            assert_eq!(state.doc_of(state.active_tab_id().unwrap()).unwrap().title(), name);
        }
    }

    fn holding(text: &str) -> (AppState, Workers, TabId) {
        let (w, _rx) = Workers::new();
        let mut state = AppState::default();
        let doc = state.docs.insert(Document::new(None, Rope::from_str(text)));
        state.open_doc_tab(doc);
        let tab = state.active_tab_id().unwrap();
        (state, w, tab)
    }

    /// What it began on part of a word stays parts, also past one that is whole,
    /// and the other way round.
    #[test]
    fn select_next_goes_on_as_it_began() {
        for (text, mode, all) in [
            ("foobar foo xfoo foo", Occurrence::Next, vec![(0, 3), (7, 10), (12, 15), (16, 19)]),
            ("foo foobar foo", Occurrence::Next, vec![(0, 3), (11, 14)]),
            ("foobar foo xfoo foo", Occurrence::Skip, vec![(16, 19)]),
        ] {
            let (mut state, w, tab) = holding(text);
            state.views.get_mut(&tab).unwrap().set_carets(vec![Caret { anchor: 0, ..Caret::at(3) }]);
            for _ in 0..3 {
                state.apply(Action::SelectOccurrence { tab, mode }, &w);
            }
            let carets: Vec<_> = state.views[&tab].carets().iter().map(Caret::range).collect();
            assert_eq!(carets, all, "{text:?} {mode:?}");
        }
    }

    /// A line selected whole is indented also where it has no break to select
    /// with it, and part of one gives way to the tab.
    #[test]
    fn tab_indents_a_line_selected_whole() {
        for (from, to, wanted) in [(8, 11, "a\n    b\n    end"), (2, 7, "a\n        b\nend"), (9, 11, "a\n    b\ne   ")] {
            let (mut state, w, tab) = holding("a\n    b\nend");
            state.views.get_mut(&tab).unwrap().set_carets(vec![Caret { anchor: from, ..Caret::at(to) }]);
            state.apply(Action::Edit { tab, op: EditOp::Indent }, &w);
            assert_eq!(state.doc_of(tab).unwrap().text.to_string(), wanted);
        }
    }

    /// Lines coming and going above what another view of the file shows leave it
    /// showing the same ones, a folded block among them and an undo too.
    #[test]
    fn another_view_keeps_its_page_as_lines_come_and_go_above() {
        for is_folded in [false, true] {
            let text: String = (0..300).map(|n| format!("{}line {n}\n", if (11..15).contains(&n) { "  " } else { "" })).collect();
            let (mut state, w, tab) = holding(&text);
            state.apply(Action::CloneTab(0), &w);
            let other = state.active_tab_id().unwrap();
            let view = state.views.get_mut(&other).unwrap();
            (view.rows, view.scroll_y) = (10, 100.5);
            if is_folded {
                state.apply(Action::Fold { tab: other, at: Some(text.find("line 10").unwrap()), how: tab::FoldOp::Fold }, &w);
            }
            let shown = |state: &AppState| {
                let view = &state.views[&other];
                (state.docs[view.doc].text.line(view.folds.to_doc(view.scroll_y as usize)).to_string(), view.scroll_y.fract())
            };
            let was = shown(&state);
            state.views.get_mut(&tab).unwrap().set_carets(vec![Caret::at(0), Caret { primary: false, ..Caret::at(20) }]);
            for op in [EditOp::Paste("new\n".repeat(7)), EditOp::Newline, EditOp::DeleteLines, EditOp::Insert("x".into())] {
                state.apply(Action::Edit { tab, op }, &w);
                assert_eq!(shown(&state), was, "folded: {is_folded}");
            }
            for _ in 0..4 {
                state.apply(Action::Undo { tab }, &w);
                assert_eq!(shown(&state), was, "undone, folded: {is_folded}");
            }
            // Right above the page, and what it starts with taken away.
            let top = state.docs[state.views[&other].doc].text.to_string().find(&was.0).unwrap();
            state.views.get_mut(&tab).unwrap().set_cursor(top, false);
            state.apply(Action::Edit { tab, op: EditOp::Paste("new\n".into()) }, &w);
            assert_eq!(shown(&state), was);
        }
    }

    /// Going to a place in a file goes there in the view of it in front, not in
    /// the first of its tabs.
    #[test]
    fn a_place_is_gone_to_in_the_view_in_front() {
        let (mut state, w, first) = with_a_file();
        let path = state.doc_of(first).unwrap().path.clone().unwrap();
        state.apply(Action::CloneTab(state.win().active_tab.unwrap()), &w);
        let second = state.active_tab_id().unwrap();
        assert_ne!(first, second);
        let was = state.views[&first].cursor();
        state.apply(Action::RevealLocation { path: path.clone(), line: 0, col: 3, utf16: false, from: None }, &w);
        assert_eq!((state.active_tab_id(), state.views[&second].cursor(), state.views[&first].cursor()), (Some(second), 3, was));
        state.apply(Action::OpenPath(path), &w);
        assert_eq!(state.active_tab_id(), Some(second));
    }

    /// One step out is one tab stop, whatever mix of blanks makes it.
    #[test]
    fn outdent_takes_a_whole_level() {
        for (text, wanted) in [(" \tx", "x"), ("\t\tx", "\tx"), ("  \t  x", "  x"), ("    \tx", "\tx"), ("x", "x")] {
            let (mut state, w, tab) = holding(text);
            state.apply(Action::Edit { tab, op: EditOp::Outdent }, &w);
            assert_eq!(state.doc_of(tab).unwrap().text.to_string(), wanted, "{text:?}");
        }
    }

    /// What a tab is called may be no name for a file.
    #[test]
    fn a_name_to_save_under_is_one_a_disk_takes() {
        for (label, name) in [("Find: a/b*", "Find a b"), ("two\nlines\u{1b}", "two lines"), (".", "untitled"), ("notes", "notes")] {
            let mut doc = Document::new(None, Rope::new());
            doc.label = Some(label.into());
            assert_eq!(doc.file_name(), name);
        }
    }

    /// Round and round, a selection is never grown into the match beside it.
    #[test]
    fn select_next_never_takes_part_of_what_is_selected() {
        for (text, first, all) in [
            ("    x", (0, 2), vec![(0, 2), (2, 4)]),
            ("aaa b aaa", (0, 2), vec![(0, 2), (6, 8)]),
            ("aaaa", (1, 3), vec![(1, 3)]),
            ("\t\tx\n\t\t\ty\n\t\tz", (4, 6), vec![(0, 2), (4, 6), (9, 11)]),
        ] {
            let (mut state, w, tab) = holding(text);
            state.views.get_mut(&tab).unwrap().set_carets(vec![Caret { anchor: first.0, ..Caret::at(first.1) }]);
            for _ in 0..6 {
                state.apply(Action::SelectOccurrence { tab, mode: Occurrence::Next }, &w);
            }
            let carets: Vec<_> = state.views[&tab].carets().iter().map(Caret::range).collect();
            assert_eq!(carets, all, "{text:?}");
        }
    }

    /// A folded block is one row to what moves past it, and stays folded, as
    /// does one that is moved, and both through Undo and Redo.
    #[test]
    fn lines_move_past_a_folded_block_and_it_stays_folded() {
        let block = |name: &str| format!("{name}\n  one\n  two\n");
        let (a, b) = (block("a"), block("b"));
        let up = EditOp::MoveLines { down: false };
        let down = EditOp::MoveLines { down: true };
        let swap = EditOp::Transpose(Transpose::Lines);
        for ending in ["\n", "\r\n"] {
            for (text, folded, caret_on, op, wanted, heads) in [
                (format!("x\n{a}y"), vec![1], 0, &down, format!("{a}x\ny"), vec![0]),
                (format!("x\n{a}y"), vec![1], 4, &up, format!("x\ny\n{}", a.trim_end()), vec![2]),
                (format!("x\n{a}y"), vec![1], 4, &swap, format!("x\ny\n{}", a.trim_end()), vec![2]),
                (format!("x\n{a}y"), vec![1], 1, &down, format!("x\ny\n{}", a.trim_end()), vec![2]),
                (format!("x\n{a}y"), vec![1], 1, &up, format!("{a}x\ny"), vec![0]),
                (format!("{a}{b}"), vec![0, 3], 0, &down, format!("{b}{a}"), vec![0, 3]),
                (format!("{a}{b}z\n"), vec![0, 3], 3, &up, format!("{b}{a}z\n"), vec![0, 3]),
                (format!("{a}{b}z\n"), vec![0], 3, &up, format!("b\n{a}  one\n  two\nz\n"), vec![1]),
            ] {
                let (text, wanted) = (text.replace('\n', ending), wanted.replace('\n', ending));
                let (mut state, w, tab) = holding(&text);
                let doc = state.views[&tab].doc;
                for &line in &folded {
                    let at = state.docs[doc].text.line_to_char(line);
                    state.apply(Action::Fold { tab, at: Some(at), how: tab::FoldOp::Fold }, &w);
                }
                let at = state.docs[doc].text.line_to_char(caret_on);
                state.views.get_mut(&tab).unwrap().set_carets(vec![Caret::at(at)]);
                let said = format!("{op:?} at line {caret_on} of {text:?}");
                state.apply(Action::Edit { tab, op: op.clone() }, &w);
                assert_eq!(state.docs[doc].text.to_string(), wanted, "{said}");
                assert_eq!(state.views[&tab].folds.heads(), heads, "{said}");
                state.apply(Action::Undo { tab }, &w);
                assert_eq!(state.docs[doc].text.to_string(), text, "{said}");
                assert_eq!(state.views[&tab].folds.heads(), folded, "undone: {said}");
                state.apply(Action::Redo { tab }, &w);
                assert_eq!(state.docs[doc].text.to_string(), wanted, "{said}");
                assert_eq!(state.views[&tab].folds.heads(), heads, "redone: {said}");
            }
        }
    }

    /// A file of ours that is kept elsewhere goes by the name it has here.
    #[test]
    fn a_settings_file_that_is_a_link_is_read_again_when_its_target_changes() {
        let (w, rx) = Workers::new();
        let mut state = AppState::default();
        // What is really there is not looked at.
        state.user_folders.root = None;
        let kept = crate::testing::temp_path("dotfile.json");
        std::fs::write(&kept, "{}\n").unwrap();
        let link = crate::user::dir().unwrap().join("settings/settings.json");
        let links = HashMap::from([(kept.clone(), link.clone())]);
        state.apply(Action::UserFoldersFound { folders: Vec::new(), files: vec![link.clone()], links }, &w);
        assert!(state.doc_watches_due, "its folder is watched");
        state.apply(Action::FsChanged(vec![(kept.clone(), crate::workers::lsp::Touch::Changed)]), &w);
        let mark = crate::workers::fs::mark("{}\n");
        assert!(pump(&mut state, &w, &rx, |state| state.user_marks.get(&link) == Some(&mark)));
        assert!(!state.user_marks.contains_key(&kept));
    }
