//! Incremental tree-sitter highlighting, off the UI thread.
//!
//! The UI applies a cheap `InputEdit` bookkeeping entry per keystroke and ships
//! it here with an O(1) rope clone. The worker reparses incrementally and
//! returns a line-indexed map. Between the edit and the reply the editor draws
//! slightly stale colors for a frame or two — that is exactly the staleness the
//! derived layer exists to absorb.

use std::collections::HashMap;

use crossbeam_channel::{Receiver, Sender};
use ropey::Rope;
use tree_sitter::{Parser, Query, QueryCursor, StreamingIterator};

use crate::state::action::Action;
use crate::state::document::{DocId, TsEdit};
use crate::syntax::{style_for_capture, HighlightMap, Language, Segment, Span, Style};

pub struct HighlightRequest {
    pub doc: DocId,
    pub version: u64,
    pub language: Language,
    pub text: Rope,
    pub edits: Vec<TsEdit>,
    /// Line runs with a grammar of their own. Empty for a file, which is one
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
}

impl HighlightHandle {
    pub fn request(&self, req: HighlightRequest) {
        let _ = self.tx.send(Message::Request(Box::new(req)));
    }
    pub fn drop_doc(&self, doc: DocId) {
        let _ = self.tx.send(Message::Drop(doc));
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

struct DocState {
    tree: tree_sitter::Tree,
    language: Language,
}

fn run(rx: Receiver<Message>, actions: Sender<Action>) {
    let mut parser = Parser::new();
    let mut queries: HashMap<Language, Option<Query>> = HashMap::new();
    let mut docs: HashMap<DocId, DocState> = HashMap::new();

    while let Ok(msg) = rx.recv() {
        match msg {
            Message::Drop(doc) => {
                docs.remove(&doc);
            }
            Message::Request(req) => {
                let HighlightRequest {
                    doc,
                    version,
                    language,
                    text,
                    edits,
                    segments,
                } = *req;

                // A composed document: one parse per segment, each with its own
                // grammar, stacked back into one line-indexed map. There is no
                // incremental path because there are no edits — these documents
                // are built once and read.
                if !segments.is_empty() {
                    docs.remove(&doc);
                    let mut lines: Vec<Box<[Span]>> =
                        vec![Box::from(Vec::new()); text.len_lines()];
                    for segment in &segments {
                        let Some((ts_language, query_src)) = segment.language.grammar() else {
                            continue;
                        };
                        let query = queries
                            .entry(segment.language)
                            .or_insert_with(|| Query::new(&ts_language, query_src).ok());
                        let Some(query) = query.as_ref() else { continue };
                        if parser.set_language(&ts_language).is_err() {
                            continue;
                        }
                        let line_count = text.len_lines();
                        let start = text.line_to_char(segment.start_line.min(line_count));
                        let end = if segment.end_line >= line_count {
                            text.len_chars()
                        } else {
                            text.line_to_char(segment.end_line)
                        };
                        if end <= start {
                            continue;
                        }
                        let slice = Rope::from_str(&text.slice(start..end).to_string());
                        let Some(tree) = parser.parse(slice.to_string(), None) else {
                            continue;
                        };
                        let map = build_map(&slice, &tree, query);
                        for (offset, spans) in map.lines.into_iter().enumerate() {
                            match lines.get_mut(segment.start_line + offset) {
                                Some(slot) => *slot = spans,
                                None => break,
                            }
                        }
                    }
                    let _ = actions.send(Action::Highlights {
                        doc,
                        version,
                        map: HighlightMap { lines },
                    });
                    continue;
                }

                let Some((ts_language, query_src)) = language.grammar() else {
                    docs.remove(&doc);
                    let _ = actions.send(Action::Highlights {
                        doc,
                        version,
                        map: HighlightMap::default(),
                    });
                    continue;
                };

                let query = queries.entry(language).or_insert_with(|| {
                    match Query::new(&ts_language, query_src) {
                        Ok(q) => Some(q),
                        Err(e) => {
                            eprintln!("highlight query for {} failed: {e}", language.name());
                            None
                        }
                    }
                });
                let Some(query) = query.as_ref() else {
                    let _ = actions.send(Action::Highlights {
                        doc,
                        version,
                        map: HighlightMap::default(),
                    });
                    continue;
                };

                if parser.set_language(&ts_language).is_err() {
                    continue;
                }

                // Reuse the previous tree when the language still matches.
                let old = match docs.get_mut(&doc) {
                    Some(state) if state.language == language => {
                        for edit in &edits {
                            state.tree.edit(&(*edit).into());
                        }
                        Some(&state.tree)
                    }
                    _ => None,
                };

                let mut callback = |byte: usize, _: tree_sitter::Point| -> &[u8] {
                    if byte >= text.len_bytes() {
                        return &[];
                    }
                    let (chunk, chunk_start, _, _) = text.chunk_at_byte(byte);
                    &chunk.as_bytes()[byte - chunk_start..]
                };

                let Some(tree) = parser.parse_with_options(&mut callback, old, None) else {
                    continue;
                };

                let map = build_map(&text, &tree, query);
                docs.insert(doc, DocState { tree, language });

                if actions
                    .send(Action::Highlights { doc, version, map })
                    .is_err()
                {
                    return;
                }
            }
        }
    }
}

struct RopeText<'a>(&'a Rope);

impl<'a> tree_sitter::TextProvider<Vec<u8>> for RopeText<'a> {
    type I = std::iter::Once<Vec<u8>>;
    fn text(&mut self, node: tree_sitter::Node) -> Self::I {
        let len = self.0.len_bytes();
        let range = node.byte_range();
        let slice = self.0.byte_slice(range.start.min(len)..range.end.min(len));
        std::iter::once(slice.to_string().into_bytes())
    }
}

/// Collect captures, resolve overlaps, and bucket them per line so the editor
/// can look up a visible line in O(1).
fn build_map(text: &Rope, tree: &tree_sitter::Tree, query: &Query) -> HighlightMap {
    let names = query.capture_names();
    let styles: Vec<Style> = names.iter().map(|n| style_for_capture(n)).collect();

    let mut cursor = QueryCursor::new();
    let mut raw: Vec<(usize, usize, Style)> = Vec::new();
    let mut captures = cursor.captures(query, tree.root_node(), RopeText(text));
    while let Some((m, _)) = captures.next() {
        for cap in m.captures {
            let style = styles
                .get(cap.index as usize)
                .copied()
                .unwrap_or(Style::Default);
            if style == Style::Default {
                continue;
            }
            let r = cap.node.byte_range();
            if r.end > r.start {
                raw.push((r.start, r.end, style));
            }
        }
    }

    // Outermost first, so nested (more specific) captures land on top.
    raw.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| b.1.cmp(&a.1)));

    let line_count = text.len_lines();
    let mut buckets: Vec<Vec<(u32, u32, Style)>> = vec![Vec::new(); line_count];
    let mut last_range = (usize::MAX, usize::MAX);

    for (start_byte, end_byte, style) in raw {
        // Identical ranges: first capture wins, matching tree-sitter semantics.
        if (start_byte, end_byte) == last_range {
            continue;
        }
        last_range = (start_byte, end_byte);

        let start_char = text.byte_to_char(start_byte.min(text.len_bytes()));
        let end_char = text.byte_to_char(end_byte.min(text.len_bytes()));
        let first_line = text.char_to_line(start_char);
        let last_line = text.char_to_line(end_char.min(text.len_chars()));

        for line in first_line..=last_line.min(line_count.saturating_sub(1)) {
            let line_start = text.line_to_char(line);
            let line_len = text.line(line).len_chars();
            let s = start_char.max(line_start) - line_start;
            let e = (end_char.min(line_start + line_len)).saturating_sub(line_start);
            if e > s {
                buckets[line].push((s as u32, e as u32, style));
            }
        }
    }

    let lines = buckets
        .into_iter()
        .enumerate()
        .map(|(line, spans)| {
            if spans.is_empty() {
                return Box::<[Span]>::from(Vec::new());
            }
            let line_len = text.line(line).len_chars();
            let mut cells = vec![Style::Default; line_len];
            for (s, e, style) in spans {
                for cell in cells
                    .iter_mut()
                    .take((e as usize).min(line_len))
                    .skip(s as usize)
                {
                    *cell = style;
                }
            }
            rle(&cells)
        })
        .collect();

    HighlightMap { lines }
}

fn rle(cells: &[Style]) -> Box<[Span]> {
    let mut out: Vec<Span> = Vec::new();
    let mut i = 0;
    while i < cells.len() {
        let style = cells[i];
        let start = i;
        while i < cells.len() && cells[i] == style {
            i += 1;
        }
        if style != Style::Default {
            out.push(Span {
                start: start as u32,
                end: i as u32,
                style,
            });
        }
    }
    out.into_boxed_slice()
}
