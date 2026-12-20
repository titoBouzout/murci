//! Replies, as the protocol writes them, into the shapes the state reads.

use super::*;
use std::path::{Path, PathBuf};
use serde_json::Value;
use crate::state::document::{Diagnostic, Severity};

/// `CompletionList` or a bare array of items, into the rows a list is made of.
///
/// The protocol has accumulated three ways to say what a row inserts — the
/// label, `insertText`, and a `textEdit` carrying its own range — and two
/// shapes of the last one (`TextEdit`, and the `InsertReplaceEdit` that offers
/// a second range for eating the word the caret is inside). They collapse to
/// two answers here: the string that goes in, and where the run it replaces
/// begins. Everything else about the item is dropped rather than carried, for
/// the reason [`Completion`] gives.
pub(super) fn parse_completions(result: &Value) -> (Vec<Completion>, bool) {
    let (array, incomplete) = match result {
        Value::Array(items) => (items.as_slice(), false),
        Value::Object(list) => (
            list.get("items").and_then(|i| i.as_array()).map(|a| a.as_slice()).unwrap_or(&[]),
            list.get("isIncomplete").and_then(|i| i.as_bool()).unwrap_or(false),
        ),
        _ => (&[][..], false),
    };
    let text = |value: Option<&Value>| -> Option<String> {
        value.and_then(|v| v.as_str()).map(str::to_string).filter(|s| !s.is_empty())
    };
    let items = array
        .iter()
        .filter_map(|item| {
            let label = text(item.get("label"))?;
            // A `textEdit` says both what goes in and what it goes in place
            // of. The `insert` range is the one to take from an
            // `InsertReplaceEdit`: `replace` covers the rest of the word the
            // caret is standing in, and eating text to the *right* of the
            // caret is not what typing a name does.
            let edit = item.get("textEdit");
            let range = edit
                .and_then(|e| e.get("insert").or_else(|| e.get("range")))
                .and_then(|r| r.get("start"))
                .and_then(|start| Some((
                    start.get("line")?.as_u64()? as usize,
                    start.get("character")?.as_u64()? as usize,
                )));
            let insert = text(edit.and_then(|e| e.get("newText")))
                .or_else(|| text(item.get("insertText")))
                .unwrap_or_else(|| label.clone());
            let extra = item
                .get("additionalTextEdits")
                .and_then(|e| e.as_array())
                .map(|edits| edits.iter().filter_map(one_edit).collect())
                .unwrap_or_default();
            Some(Completion {
                filter: text(item.get("filterText")).unwrap_or_else(|| label.clone()),
                sort: text(item.get("sortText")).unwrap_or_else(|| label.clone()),
                detail: text(item.get("detail")).unwrap_or_default(),
                kind: item.get("kind").and_then(|k| k.as_u64()).unwrap_or(0) as u32,
                snippet: item.get("insertTextFormat").and_then(|f| f.as_u64()) == Some(2),
                // Both spellings: `deprecated` is the old one and still what
                // several servers send, `tags` carrying a `1` is the new.
                deprecated: item.get("deprecated").and_then(|d| d.as_bool()).unwrap_or(false)
                    || item
                        .get("tags")
                        .and_then(|t| t.as_array())
                        .is_some_and(|tags| tags.iter().any(|t| t.as_u64() == Some(1))),
                preselect: item.get("preselect").and_then(|p| p.as_bool()).unwrap_or(false),
                start: range,
                label,
                insert,
                extra,
            })
        })
        .collect();
    (items, incomplete)
}

/// One `TextEdit`: the span it covers and what goes in its place.
pub(super) fn one_edit(value: &Value) -> Option<(Span, String)> {
    let range = value.get("range")?;
    let at = |end: &str, field: &str| -> Option<usize> {
        Some(range.get(end)?.get(field)?.as_u64()? as usize)
    };
    Some((
        Span {
            line: at("start", "line")?,
            character: at("start", "character")?,
            end_line: at("end", "line")?,
            end_character: at("end", "character")?,
        },
        value.get("newText")?.as_str()?.to_string(),
    ))
}

/// `Hover.contents`, in all three shapes the protocol has accumulated:
/// `MarkupContent`, a `MarkedString`, or an array of either. Everything is
/// normalised to markdown, so the popup has one thing to parse — a plain
/// `MarkedString` with a language becomes the fenced block it means.
pub(super) fn parse_hover(result: &Value) -> Option<String> {
    fn one(value: &Value, out: &mut String) {
        let piece = match value {
            Value::String(s) => s.clone(),
            Value::Object(map) => match (map.get("kind"), map.get("value"), map.get("language")) {
                // MarkupContent: already markdown (or plain text, which reads
                // as markdown well enough).
                (Some(_), Some(Value::String(v)), _) => v.clone(),
                (None, Some(Value::String(v)), Some(Value::String(lang))) => {
                    format!("```{lang}\n{v}\n```")
                }
                (_, Some(Value::String(v)), _) => v.clone(),
                _ => return,
            },
            _ => return,
        };
        if piece.trim().is_empty() {
            return;
        }
        if !out.is_empty() {
            out.push_str("\n\n");
        }
        out.push_str(piece.trim_end());
    }

    let contents = result.get("contents")?;
    let mut out = String::new();
    match contents {
        Value::Array(items) => {
            for item in items {
                one(item, &mut out);
            }
        }
        other => one(other, &mut out),
    }
    (!out.trim().is_empty()).then_some(out)
}

/// `DocumentSymbol[]` or `SymbolInformation[]` — one flat list either way.
///
/// The protocol has two answers to the same question and servers pick either.
/// The modern one is a tree, each node carrying a `range` (the whole
/// declaration) and a `selectionRange` (its name); the older one is a flat list
/// of `SymbolInformation`, whose place is a `location` and whose nesting, if
/// any, is a `containerName` string. Both become the same list of [`Symbol`]s
/// here, so nothing downstream has to know which kind of server it is talking
/// to.
///
/// The tree is flattened in document order, parents before children, with the
/// depth recorded — which is what a list of rows can show and a tree cannot.
/// Recursion is bounded by the nesting of the file's own declarations, not by
/// its length: a file of ten thousand functions is ten thousand siblings at
/// depth zero.
pub(super) fn parse_symbols(result: &Value) -> Vec<Symbol> {
    fn point(value: Option<&Value>) -> (usize, usize) {
        let line = value
            .and_then(|p| p.get("line"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        let character = value
            .and_then(|p| p.get("character"))
            .and_then(Value::as_u64)
            .unwrap_or(0) as usize;
        (line, character)
    }

    fn walk(items: &[Value], depth: usize, out: &mut Vec<Symbol>) {
        for item in items {
            let Some(name) = item.get("name").and_then(Value::as_str) else {
                continue;
            };
            // The name's own range where the server gives one, the whole
            // declaration where it does not, and a `SymbolInformation`'s
            // `location.range` when it is one of those. What this is for is
            // landing the caret on the name, so the narrowest range wins.
            let range = item
                .get("selectionRange")
                .or_else(|| item.get("range"))
                .or_else(|| item.get("location").and_then(|l| l.get("range")));
            let (line, character) = point(range.and_then(|r| r.get("start")));
            let (end_line, end_character) = point(range.and_then(|r| r.get("end")));
            out.push(Symbol {
                name: name.to_string(),
                detail: item
                    .get("detail")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string(),
                kind: item.get("kind").and_then(Value::as_u64).unwrap_or(0) as u32,
                line,
                character,
                end_line,
                end_character,
                depth,
            });
            if let Some(children) = item.get("children").and_then(Value::as_array) {
                walk(children, depth + 1, out);
            }
        }
    }

    let mut out = Vec::new();
    if let Some(items) = result.as_array() {
        walk(items, 0, &mut out);
    }
    out
}

/// `Location`, `Location[]` or `LocationLink[]` — one list of places either way.
/// What `documentHighlight` answers: an array of `{ range, kind }`, where the
/// kind says read, write or plain text. The kind is dropped — the underline is
/// one colour, because "this name, here too" is the whole message, and three
/// colours under a line of code is a legend to learn rather than a thing to
/// see.
///
/// Sorted by where they start, so the ones on screen are a contiguous slice
/// found by binary search rather than a list scanned every frame.
pub(super) fn parse_ranges(result: &Value) -> Vec<Span> {
    let Some(items) = result.as_array() else {
        return Vec::new();
    };
    let number = |value: Option<&Value>| value.and_then(Value::as_u64).unwrap_or(0) as usize;
    let mut out: Vec<Span> = items
        .iter()
        .filter_map(|item| {
            // A `range` of its own, or the highlight *is* the range: servers
            // have answered both, and the second costs one `or_else`.
            let range = item.get("range").unwrap_or(item);
            let (start, end) = (range.get("start")?, range.get("end")?);
            Some(Span {
                line: number(start.get("line")),
                character: number(start.get("character")),
                end_line: number(end.get("line")),
                end_character: number(end.get("character")),
            })
        })
        .collect();
    out.sort_by_key(|span| (span.line, span.character));
    out
}

/// One protocol range, in the coordinates everything here is written in.
pub(super) fn parse_span(range: &Value) -> Option<Span> {
    let number = |at: &Value, field: &str| at.get(field).and_then(Value::as_u64).unwrap_or(0) as usize;
    let (start, end) = (range.get("start")?, range.get("end")?);
    Some(Span {
        line: number(start, "line"),
        character: number(start, "character"),
        end_line: number(end, "line"),
        end_character: number(end, "character"),
    })
}

/// A list of `TextEdit`s for one file, newest-first order preserved.
///
/// Sorted by where they start, which is not how servers send them — several
/// answer a rename bottom-up because that is the order the edits apply in on a
/// naive client. This one applies them itself and needs to know they do not
/// overlap, and both of those are questions about a sorted list.
pub(super) fn parse_edits(value: &Value) -> Vec<(Span, String)> {
    let Some(items) = value.as_array() else {
        return Vec::new();
    };
    let mut out: Vec<(Span, String)> = items
        .iter()
        .filter_map(|item| {
            let span = parse_span(item.get("range")?)?;
            let text = item.get("newText").and_then(|t| t.as_str()).unwrap_or_default();
            Some((span, text.to_string()))
        })
        .collect();
    out.sort_by_key(|(span, _)| (span.line, span.character));
    out
}

/// A `WorkspaceEdit`, in either of the two shapes the protocol has for one.
///
/// `changes` is a map of uri to edits and says nothing about order;
/// `documentChanges` is a list, may carry the version each file was computed
/// against, and is the only one that can move a file. Both come out as the
/// same list — the state applies it the same way either way, and a client that
/// understood only the older shape would silently drop the file move that
/// makes renaming a Rust module work.
pub(super) fn parse_workspace_edit(edit: &Value) -> Vec<Fix> {
    let mut out = Vec::new();
    if let Some(changes) = edit.get("documentChanges").and_then(|c| c.as_array()) {
        for change in changes {
            match change.get("kind").and_then(|k| k.as_str()) {
                Some("rename") => {
                    let from = change.get("oldUri").and_then(|u| u.as_str()).and_then(uri_to_path);
                    let to = change.get("newUri").and_then(|u| u.as_str()).and_then(uri_to_path);
                    if let (Some(from), Some(to)) = (from, to) {
                        out.push(Fix::Moved { from, to });
                    }
                }
                Some("create") => {
                    if let Some(path) = change.get("uri").and_then(|u| u.as_str()).and_then(uri_to_path) {
                        out.push(Fix::Create(path));
                    }
                }
                Some("delete") => {
                    if let Some(path) = change.get("uri").and_then(|u| u.as_str()).and_then(uri_to_path) {
                        out.push(Fix::Delete(path));
                    }
                }
                // No `kind` is a `TextDocumentEdit`: the file it is about is
                // inside, and its version is the server saying which text it
                // computed against. The version is not read here — the state
                // knows what its own buffer is at, and that is the copy the
                // answer has to still be true of.
                _ => {
                    let uri = change
                        .get("textDocument")
                        .and_then(|d| d.get("uri"))
                        .and_then(|u| u.as_str())
                        .and_then(uri_to_path);
                    let edits = change.get("edits").map(parse_edits).unwrap_or_default();
                    if let (Some(path), false) = (uri, edits.is_empty()) {
                        out.push(Fix::Edit { path, edits });
                    }
                }
            }
        }
        return out;
    }
    if let Some(changes) = edit.get("changes").and_then(|c| c.as_object()) {
        for (uri, edits) in changes {
            let Some(path) = uri_to_path(uri) else { continue };
            let edits = parse_edits(edits);
            if !edits.is_empty() {
                out.push(Fix::Edit { path, edits });
            }
        }
    }
    out
}

/// What `prepareRename` said there is to rename here.
///
/// Three shapes: a bare range, a range with the text to open the field on, and
/// `{ defaultBehavior: true }` — which is the server saying "whatever word
/// your own idea of a word is". The last answers `None`, and the caller falls
/// back to exactly that.
pub(super) fn parse_naming(result: &Value) -> Option<(Span, String)> {
    if let Some(range) = result.get("range") {
        let span = parse_span(range)?;
        let text = result
            .get("placeholder")
            .and_then(|p| p.as_str())
            .unwrap_or_default();
        return Some((span, text.to_string()));
    }
    let span = parse_span(result)?;
    Some((span, String::new()))
}

/// What can be done here, as the server listed it.
///
/// The raw items go back to the supervisor to be kept: what *runs* one of
/// these is the item itself, given back untouched. This is only what the list
/// says on the screen.
pub(super) fn parse_code_actions(result: &Value) -> (Vec<CodeAction>, Vec<Value>) {
    let Some(items) = result.as_array() else {
        return (Vec::new(), Vec::new());
    };
    let mut rows = Vec::new();
    let mut raw = Vec::new();
    for item in items {
        // A bare `Command` is still a row: servers that predate code action
        // literals answer with them, and one of them is "organize imports".
        let title = item
            .get("title")
            .and_then(|t| t.as_str())
            .unwrap_or_default()
            .trim()
            .to_string();
        if title.is_empty() {
            continue;
        }
        rows.push(CodeAction {
            title,
            kind: item
                .get("kind")
                .and_then(|k| k.as_str())
                .unwrap_or_default()
                .to_string(),
            preferred: item
                .get("isPreferred")
                .and_then(|p| p.as_bool())
                .unwrap_or(false),
            disabled: item
                .get("disabled")
                .and_then(|d| d.get("reason"))
                .and_then(|r| r.as_str())
                .map(str::to_string),
        });
        raw.push(item.clone());
    }
    (rows, raw)
}

/// The call the caret is inside, and which argument it is at.
///
/// The active parameter is a run of the signature's own label, which the
/// protocol says in either of two ways: a pair of UTF-16 offsets into the
/// label, or the parameter's text to be found in it. Both come out as a run of
/// *chars*, because what reads it next is a string this side owns.
pub(super) fn parse_signature(result: &Value) -> Option<Signature> {
    let signatures = result.get("signatures")?.as_array()?;
    if signatures.is_empty() {
        return None;
    }
    let index = result
        .get("activeSignature")
        .and_then(|i| i.as_u64())
        .unwrap_or(0) as usize;
    let index = index.min(signatures.len() - 1);
    let signature = &signatures[index];
    let label = signature.get("label")?.as_str()?.to_string();
    let parameters = signature
        .get("parameters")
        .and_then(|p| p.as_array())
        .cloned()
        .unwrap_or_default();
    // The signature's own idea of which argument is active beats the reply's,
    // which is what the protocol says and what an overloaded call needs.
    let active = signature
        .get("activeParameter")
        .or_else(|| result.get("activeParameter"))
        .and_then(|i| i.as_u64())
        .map(|i| i as usize);
    let parameter = active.and_then(|i| parameters.get(i));
    let run = parameter.and_then(|p| p.get("label")).and_then(|label_value| {
        match label_value {
            // A pair of UTF-16 offsets into the label. Turned into chars by
            // counting through the label once, which is a line.
            Value::Array(pair) => {
                let (from, to) = (pair.first()?.as_u64()? as usize, pair.get(1)?.as_u64()? as usize);
                let mut chars = (0usize, 0usize);
                let mut units = 0usize;
                for (n, c) in label.chars().enumerate() {
                    if units == from {
                        chars.0 = n;
                    }
                    if units == to {
                        chars.1 = n;
                        break;
                    }
                    units += c.len_utf16();
                    chars.1 = n + 1;
                }
                (chars.0 < chars.1).then_some(chars)
            }
            // Or the text itself, to be found in the label.
            Value::String(text) => {
                let at = label.find(text.as_str())?;
                let from = label[..at].chars().count();
                Some((from, from + text.chars().count()))
            }
            _ => None,
        }
    });
    // What is said about the argument, or about the signature when nothing is
    // said about the argument: a call with no per-parameter documentation
    // still has a sentence above it worth reading.
    let doc = parameter
        .and_then(|p| p.get("documentation"))
        .or_else(|| signature.get("documentation"))
        .map(markup_text)
        .unwrap_or_default();
    Some(Signature {
        label,
        active: run,
        doc,
        index,
        count: signatures.len(),
    })
}

/// A `string | MarkupContent`, as the string in it.
pub(super) fn markup_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Object(_) => value
            .get("value")
            .and_then(|v| v.as_str())
            .unwrap_or_default()
            .to_string(),
        _ => String::new(),
    }
}

/// What `workspace/symbol` answered: a name and where it is written, in the
/// order the server ranked them.
///
/// Both shapes the protocol allows — a `SymbolInformation` with a whole
/// `location`, and a `WorkspaceSymbol` whose location may be a bare `uri` with
/// no range, which is the server saying "ask me to resolve it". A bare one is
/// kept, pointing at the top of the file: the caller is chasing a *name* and
/// the file it is declared in is most of the answer.
pub(super) fn parse_named(result: &Value) -> Vec<super::Declared> {
    let Some(items) = result.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in items {
        let Some(name) = item.get("name").and_then(|n| n.as_str()) else {
            continue;
        };
        let Some(location) = item.get("location") else {
            continue;
        };
        let Some(path) = location
            .get("uri")
            .and_then(|u| u.as_str())
            .and_then(uri_to_path)
        else {
            continue;
        };
        let start = location.get("range").and_then(|r| r.get("start"));
        out.push(super::Declared {
            name: name.to_string(),
            kind: item.get("kind").and_then(|k| k.as_u64()).unwrap_or(0) as u32,
            container: item
                .get("containerName")
                .and_then(|c| c.as_str())
                .unwrap_or_default()
                .to_string(),
            loc: Loc {
                path,
                line: start
                    .and_then(|s| s.get("line"))
                    .and_then(|l| l.as_u64())
                    .unwrap_or(0) as usize,
                character: start
                    .and_then(|s| s.get("character"))
                    .and_then(|c| c.as_u64())
                    .unwrap_or(0) as usize,
            },
        });
    }
    out
}

pub(super) fn parse_locations(result: &Value) -> Vec<Loc> {
    fn one(value: &Value, out: &mut Vec<Loc>) {
        // A LocationLink spells its target differently; prefer the selection
        // range, which is the name rather than the whole body.
        let (uri, range) = match value.get("targetUri") {
            Some(uri) => (
                uri,
                value
                    .get("targetSelectionRange")
                    .or_else(|| value.get("targetRange")),
            ),
            None => (
                match value.get("uri") {
                    Some(uri) => uri,
                    None => return,
                },
                value.get("range"),
            ),
        };
        let Some(path) = uri.as_str().and_then(uri_to_path) else {
            return;
        };
        let start = range.and_then(|r| r.get("start"));
        out.push(Loc {
            path,
            line: start
                .and_then(|s| s.get("line"))
                .and_then(|l| l.as_u64())
                .unwrap_or(0) as usize,
            character: start
                .and_then(|s| s.get("character"))
                .and_then(|c| c.as_u64())
                .unwrap_or(0) as usize,
        });
    }

    let mut out = Vec::new();
    match result {
        Value::Array(items) => {
            for item in items {
                one(item, &mut out);
            }
        }
        Value::Object(_) => one(result, &mut out),
        _ => {}
    }
    out
}

pub(super) fn parse_diagnostics(params: &Value) -> Option<(PathBuf, Option<u64>, Vec<Diagnostic>)> {
    let uri = params.get("uri")?.as_str()?;
    let path = uri_to_path(uri)?;
    // Which version of the file this is an opinion about, when the server says
    // — it is the one thing that tells an answer about the text on screen from
    // an answer about text that has been typed over since.
    let version = params.get("version").and_then(|v| v.as_u64());
    let items = params.get("diagnostics")?.as_array()?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let range = item.get("range")?;
        let start = range.get("start")?;
        let end = range.get("end")?;
        out.push(Diagnostic {
            line: start.get("line")?.as_u64().unwrap_or(0) as usize,
            start_u16: start.get("character")?.as_u64().unwrap_or(0) as usize,
            end_line: end.get("line")?.as_u64().unwrap_or(0) as usize,
            end_u16: end.get("character")?.as_u64().unwrap_or(0) as usize,
            severity: match item.get("severity").and_then(|s| s.as_u64()).unwrap_or(1) {
                1 => Severity::Error,
                2 => Severity::Warning,
                3 => Severity::Info,
                _ => Severity::Hint,
            },
            message: item
                .get("message")
                .and_then(|m| m.as_str())
                .unwrap_or_default()
                .to_string(),
            source: item
                .get("source")
                .and_then(|s| s.as_str())
                .map(|s| s.to_string()),
        });
    }
    // Sorted here, on the worker, because everything that reads them wants
    // them in this order: the gutter marks are the ones in the span of lines on
    // screen, found by binary search, and "the next problem after the caret" is
    // the one after the caret's line. A server publishes in whatever order it
    // found them, and sorting once per publish off the UI thread is what keeps
    // both of those proportional to the answer rather than to the file's
    // problems. Severity second, so the worst on a line is the first of them.
    out.sort_by_key(|d| (d.line, d.start_u16, d.severity));
    Some((path, version, out))
}

pub(super) fn encode_path(path: &Path) -> String {
    let raw = path.to_string_lossy();
    let mut out = String::with_capacity(raw.len() + 8);
    // Windows paths need a leading slash: file:///C:/…
    if !raw.starts_with('/') {
        out.push('/');
    }
    for byte in raw.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' | b':' => {
                out.push(byte as char)
            }
            b'\\' => out.push('/'),
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

pub fn file_uri(path: &Path) -> String {
    format!("file://{}", encode_path(path))
}

pub(super) fn dir_uri(path: &Path) -> String {
    file_uri(path)
}

pub(super) fn uri_to_path(uri: &str) -> Option<PathBuf> {
    let rest = uri.strip_prefix("file://")?;
    let rest = rest.strip_prefix("localhost").unwrap_or(rest);
    let bytes = rest.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok()?;
            if let Ok(byte) = u8::from_str_radix(hex, 16) {
                out.push(byte);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    let decoded = String::from_utf8(out).ok()?;
    // file:///C:/… on Windows.
    #[cfg(windows)]
    let decoded = decoded.trim_start_matches('/').to_string();
    Some(PathBuf::from(decoded))
}
