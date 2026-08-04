//! Sublime-syntax highlighting of the visible window, off the UI thread.
//!
//! A `.sublime-syntax` is a line-oriented state machine: what line *n* looks
//! like depends only on the state line *n-1* left behind. That is what makes
//! this cheap. The worker keeps a checkpoint of that state every
//! [`STRIDE`] lines, so colouring a window means resuming from the nearest
//! checkpoint below it and running forward — at most a stride of lines nobody
//! can see, then the rows that are on screen.
//!
//! So an edit costs a stride plus a viewport no matter how long the file is,
//! and scrolling costs the same. Nothing here is ever proportional to the
//! document; the one exception is the *first* jump into a region no checkpoint
//! covers yet, which has to run the machine down to it. That is inherent to a
//! line-state machine — there is no way to know what line 40,000 is inside of
//! without reading what came before — and it is paid once, off the UI thread,
//! because the checkpoints it lays down on the way stay.
//!
//! Between an edit and the reply the editor draws slightly stale colors for a
//! frame or two: exactly the staleness the derived layer exists to absorb.

use std::collections::HashMap;
use std::path::PathBuf;

use crossbeam_channel::{Receiver, Sender};
use ropey::Rope;
use syntect::parsing::{ParseState, ScopeStack, SyntaxSet};

use crate::state::action::Action;
use crate::state::document::DocId;
use crate::syntax::sublime::{Styler, Syntaxes};
use crate::syntax::{HighlightMap, Language, Segment, Span, Style};

/// Lines between saved parse states. Small enough that an edit re-runs a
/// trivial amount of text, large enough that a long file's checkpoints stay a
/// rounding error against the rope itself.
const STRIDE: usize = 128;

/// Rows added above and below the window that was asked for, so scrolling by a
/// line or two is answered by the map already in hand rather than by a round
/// trip to the worker.
const MARGIN: usize = 64;

pub struct HighlightRequest {
    pub doc: DocId,
    pub version: u64,
    pub language: Language,
    /// What the document is called on disk, when it is a file: the extension
    /// is how a language the `Language` menu never heard of still gets a
    /// syntax.
    pub path: Option<PathBuf>,
    /// A syntax named outright — from the status bar's menu, for this file, or
    /// from the pin on its extension. Resolved by the state layer, because that
    /// is where both of those live; the worker only obeys it.
    pub syntax_choice: Option<std::sync::Arc<str>>,
    pub text: Rope,
    /// First line whose text changed since the last request. Checkpoints at or
    /// before it survive — an edit on line 900 cannot change what line 100 is
    /// inside of — so only the tail is thrown away.
    pub dirty_from: usize,
    /// Lines the editor wants coloured, end exclusive.
    pub window: (usize, usize),
    /// Line runs with a syntax of their own. Empty for a file, which is one
    /// language throughout; non-empty only for a composed document, where each
    /// run is parsed separately and the maps are stacked back up.
    pub segments: Vec<Segment>,
}

#[derive(Clone)]
pub struct HighlightHandle {
    tx: Sender<Message>,
}

enum Message {
    Request(Box<HighlightRequest>),
    Drop(DocId),
    /// The definitions on disk changed. Rebuild the set and forget every
    /// checkpoint: they were produced by syntaxes that may no longer exist.
    Reload,
}

impl HighlightHandle {
    pub fn request(&self, req: HighlightRequest) {
        let _ = self.tx.send(Message::Request(Box::new(req)));
    }
    pub fn drop_doc(&self, doc: DocId) {
        let _ = self.tx.send(Message::Drop(doc));
    }
    /// Re-read the syntax definitions, including the user's own.
    pub fn reload(&self) {
        let _ = self.tx.send(Message::Reload);
    }
}

pub fn spawn(actions: Sender<Action>) -> HighlightHandle {
    let (tx, rx) = crossbeam_channel::unbounded();
    std::thread::Builder::new()
        .name("highlight-worker".into())
        .spawn(move || run(rx, actions))
        .expect("spawn highlight worker");
    HighlightHandle { tx }
}

/// The parse state as it stood *before* a line, and the scope stack with it.
#[derive(Clone)]
struct Checkpoint {
    state: ParseState,
    stack: ScopeStack,
}

/// What the worker remembers about one document between requests.
struct DocCache {
    /// The syntax these checkpoints were produced by. A document whose
    /// language changed keeps none of them.
    syntax: String,
    /// Checkpoint `i` is the state before line `i * STRIDE`. Contiguous from
    /// zero, always — a gap would be a state nobody can reconstruct.
    checkpoints: Vec<Checkpoint>,
}

fn run(rx: Receiver<Message>, actions: Sender<Action>) {
    // Built once, here, and never mutated: the UI thread neither waits for it
    // nor shares it.
    let mut syntaxes = Syntaxes::load();
    let mut styler = Styler::new();
    let mut docs: HashMap<DocId, DocCache> = HashMap::new();
    // What the set can colour with, said once as soon as it is known: this is
    // the only thread the set lives on, and the status bar's menu has to be
    // able to offer what is actually there rather than the twenty names the
    // `Language` enum happens to carry.
    let _ = actions.send(Action::SyntaxesListed(syntaxes.names()));

    while let Ok(msg) = rx.recv() {
        match msg {
            Message::Drop(doc) => {
                docs.remove(&doc);
            }
            Message::Reload => {
                syntaxes = Syntaxes::load();
                styler = Styler::new();
                docs.clear();
                // A definition dropped into the user folder is a name the menu
                // did not have a moment ago.
                let _ = actions.send(Action::SyntaxesListed(syntaxes.names()));
            }
            Message::Request(req) => {
                let doc = req.doc;
                let version = req.version;
                let (map, syntax) = highlight(&syntaxes, &mut styler, &mut docs, *req);
                if actions
                    .send(Action::Highlights {
                        doc,
                        version,
                        syntax,
                        map,
                    })
                    .is_err()
                {
                    return;
                }
            }
        }
    }
}

fn highlight(
    syntaxes: &Syntaxes,
    styler: &mut Styler,
    docs: &mut HashMap<DocId, DocCache>,
    req: HighlightRequest,
) -> (HighlightMap, Option<std::sync::Arc<str>>) {
    let HighlightRequest {
        doc,
        language,
        path,
        syntax_choice,
        text,
        dirty_from,
        window,
        segments,
        ..
    } = req;

    let line_count = text.len_lines();
    let (first, last) = (
        window.0.saturating_sub(MARGIN).min(line_count),
        (window.1 + MARGIN).min(line_count),
    );

    // A composed document — a hover reply, an install offer — is several
    // syntaxes stacked in one buffer, and is bounded by construction. It is
    // built once and read, never edited, so there is no state worth keeping
    // between requests.
    if !segments.is_empty() {
        docs.remove(&doc);
        return (
            highlight_segments(syntaxes, styler, &text, &segments),
            None,
        );
    }

    // Enough of it to carry a shebang or a modeline, and never a whole line
    // of minified anything.
    let first_line: String = text.line(0).chars().take(256).collect();
    let syntax = syntaxes.resolve(syntax_choice.as_deref(), language, path.as_deref(), &first_line);
    let name: std::sync::Arc<str> = std::sync::Arc::from(syntax.name.as_str());

    let cache = docs.entry(doc).or_insert_with(|| DocCache {
        syntax: syntax.name.clone(),
        checkpoints: Vec::new(),
    });
    if cache.syntax != syntax.name {
        cache.syntax = syntax.name.clone();
        cache.checkpoints.clear();
    }
    // Everything the edit could not reach survives. Checkpoint `i` describes
    // the state before line `i * STRIDE`, so it is still true whenever that
    // line is at or before the first line that changed.
    cache.checkpoints.truncate(dirty_from / STRIDE + 1);
    if cache.checkpoints.is_empty() {
        cache.checkpoints.push(Checkpoint {
            state: ParseState::new(syntax),
            stack: ScopeStack::new(),
        });
    }

    // Resume from the nearest checkpoint at or below the window.
    let index = (first / STRIDE).min(cache.checkpoints.len() - 1);
    let resume = &cache.checkpoints[index];
    let mut state = resume.state.clone();
    let mut stack = resume.stack.clone();
    let mut lines: Vec<Box<[Span]>> = Vec::with_capacity(last.saturating_sub(first));

    for line in index * STRIDE..last {
        // Laid down on the way past, so the next request resumes here.
        if line.is_multiple_of(STRIDE) && line / STRIDE == cache.checkpoints.len() {
            cache.checkpoints.push(Checkpoint {
                state: state.clone(),
                stack: stack.clone(),
            });
        }
        let text_line = text.line(line);
        let owned;
        let slice = match text_line.as_str() {
            Some(s) => s,
            None => {
                owned = text_line.to_string();
                &owned
            }
        };
        let spans = parse_line(syntaxes.set(), styler, &mut state, &mut stack, slice);
        if line >= first {
            lines.push(spans);
        }
    }

    (HighlightMap { first, lines }, Some(name))
}

/// One line: advance the state machine, and turn the scope stack at each token
/// into a run of colour. Returns the runs in character columns.
fn parse_line(
    set: &SyntaxSet,
    styler: &mut Styler,
    state: &mut ParseState,
    stack: &mut ScopeStack,
    line: &str,
) -> Box<[Span]> {
    let Ok(ops) = state.parse_line(line, set) else {
        // A syntax that cannot make progress on this line: the state is no
        // longer trustworthy, but the text is still text. Uncoloured beats
        // wrong, and the next edit rebuilds from a checkpoint anyway.
        return Box::from(Vec::new());
    };

    // Byte offsets come back ascending, so one walk of the line converts all
    // of them: a line costs its own length, not its length times its tokens.
    let mut chars = line.char_indices().enumerate();
    let mut column = 0usize;
    let mut byte = 0usize;
    let mut column_at = move |offset: usize| {
        while byte < offset {
            match chars.next() {
                Some((index, (at, c))) => {
                    column = index + 1;
                    byte = at + c.len_utf8();
                }
                None => break,
            }
        }
        column
    };

    // The trailing newline is part of the line the parser is given — Sublime
    // definitions match on it — but it is not a column anybody can see.
    let visible = line.trim_end_matches(['\n', '\r']).len();

    let mut spans: Vec<Span> = Vec::new();
    let mut run_start = 0usize;
    let mut style = styler.style(stack.as_slice());
    let push = |from: usize, to: usize, style: Style, spans: &mut Vec<Span>| {
        if to <= from || style == Style::Default {
            return;
        }
        // Adjacent runs of one colour are one run: the paint pass draws a
        // span at a time, so merging here is a draw call saved per line.
        match spans.last_mut() {
            Some(last) if last.end == from as u32 && last.style == style => {
                last.end = to as u32;
            }
            _ => spans.push(Span {
                start: from as u32,
                end: to as u32,
                style,
            }),
        }
    };

    for (offset, op) in ops {
        let offset = offset.min(visible);
        if offset > run_start {
            let from = column_at(run_start);
            let to = column_at(offset);
            push(from, to, style, &mut spans);
            run_start = offset;
        }
        if stack.apply(&op).is_err() {
            break;
        }
        style = styler.style(stack.as_slice());
    }
    if visible > run_start {
        let from = column_at(run_start);
        let to = column_at(visible);
        push(from, to, style, &mut spans);
    }

    spans.into_boxed_slice()
}

/// A document assembled out of several languages: each run is parsed from a
/// fresh state with its own syntax, and the results are stacked back into one
/// map. These documents are bounded when they are built, so this is the one
/// place that reads all of a buffer — there is never much of it.
fn highlight_segments(
    syntaxes: &Syntaxes,
    styler: &mut Styler,
    text: &Rope,
    segments: &[Segment],
) -> HighlightMap {
    let line_count = text.len_lines();
    let mut lines: Vec<Box<[Span]>> = vec![Box::from(Vec::new()); line_count];
    for segment in segments {
        let syntax = syntaxes.resolve(None, segment.language, None, "");
        let mut state = ParseState::new(syntax);
        let mut stack = ScopeStack::new();
        for line in segment.start_line..segment.end_line.min(line_count) {
            let text_line = text.line(line);
            let owned;
            let slice = match text_line.as_str() {
                Some(s) => s,
                None => {
                    owned = text_line.to_string();
                    &owned
                }
            };
            lines[line] = parse_line(syntaxes.set(), styler, &mut state, &mut stack, slice);
        }
    }
    HighlightMap { first: 0, lines }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A worker kept alive across requests, so a test can watch what the
    /// second request does with what the first one left behind.
    struct Worker {
        syntaxes: Syntaxes,
        styler: Styler,
        docs: HashMap<DocId, DocCache>,
        doc: DocId,
    }

    impl Worker {
        fn new() -> Worker {
            let mut keys = slotmap::SlotMap::<DocId, ()>::with_key();
            let doc = keys.insert(());
            Worker {
                syntaxes: Syntaxes::load(),
                styler: Styler::new(),
                docs: HashMap::new(),
                doc,
            }
        }

        fn ask(
            &mut self,
            source: &str,
            language: Language,
            window: (usize, usize),
            dirty_from: usize,
        ) -> HighlightMap {
            highlight(
                &self.syntaxes,
                &mut self.styler,
                &mut self.docs,
                HighlightRequest {
                    doc: self.doc,
                    version: 1,
                    language,
                    path: None,
                    syntax_choice: None,
                    text: Rope::from_str(source),
                    dirty_from,
                    window,
                    segments: Vec::new(),
                },
            )
            .0
        }

        fn checkpoints(&self) -> usize {
            self.docs[&self.doc].checkpoints.len()
        }
    }

    fn map_of(source: &str, language: Language, window: (usize, usize)) -> HighlightMap {
        Worker::new().ask(source, language, window, 0)
    }

    fn styles(map: &HighlightMap, line: usize) -> Vec<Style> {
        map.line(line).iter().map(|s| s.style).collect()
    }

    /// The whole point: a TypeScript declaration is comments, strings,
    /// keywords, types and functions — not a page of types alone.
    #[test]
    fn typescript_gets_every_kind_of_colour() {
        let source = "// a comment\nexport function greet(name: string): number {\n  return 42;\n}\n";
        let map = map_of(source, Language::TypeScript, (0, 4));
        assert_eq!(styles(&map, 0), vec![Style::Comment]);
        let head: Vec<Style> = styles(&map, 1);
        for wanted in [Style::Keyword, Style::Function, Style::Type] {
            assert!(head.contains(&wanted), "line 1 has no {wanted:?}: {head:?}");
        }
        assert!(styles(&map, 2).contains(&Style::Number), "no number");
    }

    /// A `<script>` body is JavaScript because the HTML definition says so —
    /// no injection machinery of ours involved.
    #[test]
    fn html_colours_the_script_it_embeds() {
        let source = "<p>hi</p>\n<script>\nconst x = \"s\";\n</script>\n";
        let map = map_of(source, Language::Html, (0, 4));
        let script = styles(&map, 2);
        assert!(
            script.contains(&Style::Keyword) && script.contains(&Style::String),
            "embedded script uncoloured: {script:?}"
        );
    }

    /// A window is the lines asked for, and a line outside it answers empty
    /// rather than wrongly.
    #[test]
    fn a_window_covers_what_was_asked_for_and_no_less() {
        let source = "fn a() {}\n".repeat(1000);
        let map = map_of(&source, Language::Rust, (500, 520));
        assert!(map.covers(500, 520));
        assert!(!styles(&map, 500).is_empty());
        assert!(styles(&map, 999).is_empty(), "outside the window");
    }

    /// Resuming from a checkpoint has to give the same answer as reading from
    /// the top. A line inside a triple-quoted string is the case that catches
    /// a state machine resumed in the wrong place: nothing about the line
    /// itself says it is a string, only the state it was reached in.
    #[test]
    fn a_resumed_window_matches_one_read_from_the_top() {
        let mut source = String::from("x = 1\n");
        source.push_str(&"# filler\n".repeat(600));
        source.push_str("s = \"\"\"\nstill inside the string\n\"\"\"\n");
        // Line 601 opens the string; 602 is inside it and looks like prose.
        let line = 602;

        let whole = map_of(&source, Language::Python, (0, 610));
        assert_eq!(styles(&whole, line), vec![Style::String]);

        // A cold worker walked to the bottom first, which is what lays the
        // checkpoints down; the second ask is the one that resumes from one.
        let mut worker = Worker::new();
        worker.ask(&source, Language::Python, (0, 40), 0);
        let laid = worker.checkpoints();
        assert!(laid >= 1);
        let window = worker.ask(&source, Language::Python, (line, line + 1), usize::MAX);
        assert!(worker.checkpoints() > laid, "no checkpoints on the way down");
        assert_eq!(styles(&window, line), styles(&whole, line));

        // And once they exist, the window really does resume from one rather
        // than reading the file again.
        let resumed = worker.ask(&source, Language::Python, (line, line + 1), usize::MAX);
        assert_eq!(styles(&resumed, line), vec![Style::String]);
    }

    /// An edit invalidates what is below it and keeps what is above: the cost
    /// of typing on the last line of a long file is not the long file.
    #[test]
    fn an_edit_keeps_the_checkpoints_above_it() {
        let source = "fn a() {}\n".repeat(2000);
        let mut worker = Worker::new();
        worker.ask(&source, Language::Rust, (1900, 1920), 0);
        let all = worker.checkpoints();
        assert!(all > 10, "only {all} checkpoints over 2000 lines");

        // An edit on line 1900 cannot change what line 100 is inside of.
        worker.ask(&source, Language::Rust, (1900, 1920), 1900);
        assert_eq!(worker.checkpoints(), all);

        // An edit at the top throws the rest away.
        worker.ask(&source, Language::Rust, (0, 20), 0);
        assert_eq!(worker.checkpoints(), 1);
    }

    /// The hover popup that started all this: a composed document whose
    /// fenced block is TypeScript and whose prose is markdown, each coloured
    /// by its own syntax.
    #[test]
    fn a_composed_document_colours_each_segment_with_its_own_syntax() {
        let source = "function greet(name: string): void\n\nGreets **someone**.\n";
        let segments = vec![
            Segment {
                start_line: 0,
                end_line: 1,
                language: Language::TypeScript,
            },
            Segment {
                start_line: 1,
                end_line: 3,
                language: Language::Markdown,
            },
        ];
        let syntaxes = Syntaxes::load();
        let mut styler = Styler::new();
        let map = highlight_segments(
            &syntaxes,
            &mut styler,
            &Rope::from_str(source),
            &segments,
        );
        let signature = map.line(0).iter().map(|s| s.style).collect::<Vec<_>>();
        for wanted in [Style::Keyword, Style::Function, Style::Type] {
            assert!(
                signature.contains(&wanted),
                "the signature has no {wanted:?}: {signature:?}"
            );
        }
    }

    /// A fenced block inside a real markdown *file* is coloured too, because
    /// the Markdown definition embeds the language its fence names. No
    /// segments, no injection machinery of ours.
    #[test]
    fn markdown_colours_the_code_it_fences() {
        let source = "text\n\n```rust\nfn main() {}\n```\n";
        let map = map_of(source, Language::Markdown, (0, 6));
        let fenced = styles(&map, 3);
        assert!(
            fenced.contains(&Style::Keyword),
            "fenced rust uncoloured: {fenced:?}"
        );
    }

    /// A key is a key, not a string that happens to sit on the left.
    #[test]
    fn a_json_key_reads_as_a_key() {
        let map = map_of("{\n  \"name\": \"value\"\n}\n", Language::Json, (0, 3));
        let line = map.line(1).iter().map(|s| s.style).collect::<Vec<_>>();
        assert!(line.contains(&Style::Property), "no key: {line:?}");
        assert!(line.contains(&Style::String), "no value: {line:?}");
    }

    /// Tabs and multi-byte characters are columns, not bytes.
    #[test]
    fn spans_are_character_columns() {
        let map = map_of("let s = \"héllo\";\n", Language::Rust, (0, 1));
        let span = map
            .line(0)
            .iter()
            .find(|s| s.style == Style::String)
            .expect("a string span");
        assert_eq!(span.start, 8);
        assert_eq!(span.end, 15);
    }
}
